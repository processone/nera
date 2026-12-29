"""Compare the Cowboy plain-HTTP and HTTPS lifecycle on native Nera and BEAM.

Usage: compare.py CA_FILE COMMAND... CA_FILE signs the HTTPS listener's
certificate; COMMAND starts the hello server.
"""

import concurrent.futures
import http.client
import select
import socket
import ssl
import subprocess
import sys
import threading
import time
from pathlib import Path

BODY = b"Hello from Nera\n"
CLIENT = Path(__file__).resolve().parent / "tls_get.escript"


def new_connection(scheme, port, timeout, cafile, alpn):
    if scheme == "http":
        return http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    # Verifies the chain and the certificate's 127.0.0.1 address entry.
    context = ssl.create_default_context(cafile=cafile)
    if alpn:
        context.set_alpn_protocols(alpn)
    return http.client.HTTPSConnection("127.0.0.1", port, timeout=timeout, context=context)


def serve(scheme, port, cafile):
    """Run the request checks on one listener; return the connections left open."""
    client = new_connection(scheme, port, 5, cafile, ["http/1.1"])
    for i in range(100):
        client.request("GET", "/")
        response = client.getresponse()
        body = response.read()
        assert (response.status, body) == (200, BODY), (scheme, i, response.status, body)
        assert client.sock is not None, (scheme, "connection closed", i)
        if i == 0:
            first = client.sock
        assert client.sock is first, (scheme, "connection changed", i)
    print(f"{scheme}: 100 sequential, same connection: ok", flush=True)
    if scheme == "https":
        selected = client.sock.selected_alpn_protocol()
        assert selected == "http/1.1", selected
        print(f"https: ALPN http/1.1 selected, client negotiated {client.sock.version()}", flush=True)

    client.request("GET", "/missing")
    response = client.getresponse()
    response.read()
    assert response.status == 404, (scheme, response.status)
    assert client.sock is not None and client.sock is first, (scheme, "connection closed after 404")
    print(f"{scheme}: unknown path: 404", flush=True)

    barrier = threading.Barrier(20)

    def request(i):
        # No ALPN here: Cowboy must fall back to HTTP/1.1 when none is negotiated.
        connection = new_connection(scheme, port, 10, cafile, None)
        try:
            connection.connect()
            barrier.wait(timeout=10)
            connection.request("GET", "/")
            response = connection.getresponse()
            body = response.read()
            assert (response.status, body) == (200, BODY), (scheme, i, response.status, body)
            assert connection.sock is not None, (scheme, "concurrent connection closed", i)
            if scheme == "https":
                selected = connection.sock.selected_alpn_protocol()
                assert selected is None, (i, selected)
            return connection
        except BaseException:
            connection.close()
            raise

    with concurrent.futures.ThreadPoolExecutor(max_workers=20) as pool:
        concurrent_clients = list(pool.map(request, range(20)))
    print(f"{scheme}: 20 concurrent clients: ok", flush=True)
    return [client, *concurrent_clients]


def pinned_versions(port, cafile):
    """One request at each TLS version the server offers.

    Erlang/OTP's client pins the version because Python's TLS library may
    lack TLS 1.3, as macOS's LibreSSL 2.8 build does.
    """
    for version in ("tlsv1.2", "tlsv1.3"):
        result = subprocess.run(
            ["escript", str(CLIENT), cafile, str(port), version],
            capture_output=True, timeout=30,
        )
        assert result.returncode == 0, (version, result.returncode, result.stdout, result.stderr)
        head, _, body = result.stdout.partition(b"\r\n\r\n")
        assert head.startswith(b"HTTP/1.1 200 ") and body == BODY, (version, result.stdout)
        print(f"https: {version} request from Erlang/OTP client: 200", flush=True)


def run(cafile, command):
    start = time.monotonic()
    process = subprocess.Popen(
        command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, bufsize=1
    )
    try:
        if not select.select([process.stdout], [], [], 30)[0]:
            raise AssertionError("startup timed out")
        line = process.stdout.readline().strip()
        print("server:", line, flush=True)
        fields = line.split()
        assert len(fields) == 4 and fields[0] == "ready", line
        port, tls_port, control_port = map(int, fields[1:])
        print("startup seconds:", round(time.monotonic() - start, 3), flush=True)

        open_connections = serve("http", port, cafile) + serve("https", tls_port, cafile)
        pinned_versions(tls_port, cafile)

        control = socket.create_connection(("127.0.0.1", control_port), timeout=5)
        # Each idle connection gets Cowboy's 1 s linger_timeout to be closed by
        # its client, which these do not do, and Ranch stops its 10 connection
        # supervisors per listener one after another: about 20 s on BEAM.
        control.settimeout(60)
        stopping = time.monotonic()
        control.sendall(b"stop")
        reply = bytearray()
        while len(reply) < 7:
            chunk = control.recv(7 - len(reply))
            assert chunk, "control connection closed before stop returned"
            reply.extend(chunk)
        assert reply == b"stopped", reply
        print("stop seconds:", round(time.monotonic() - stopping, 3), flush=True)
        assert process.poll() is None, "server exited before socket checks"
        for connection in open_connections:
            connection.sock.settimeout(5)
            assert connection.sock.recv(1) == b"", "connection remains open"
            connection.close()
        for listener in (port, tls_port):
            try:
                unexpected = socket.create_connection(("127.0.0.1", listener), timeout=1)
            except (ConnectionRefusedError, ConnectionResetError):
                pass
            else:
                unexpected.close()
                raise AssertionError(f"listener {listener} still accepting")
        print(f"both stops returned ok, {len(open_connections)} connections closed, "
              "both listeners closed: ok", flush=True)
        control.sendall(b"exit")
        control.close()
        assert process.wait(timeout=10) == 0, "server failed to exit"
    finally:
        if process.poll() is None:
            process.terminate()
        try:
            stdout, stderr = process.communicate(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            stdout, stderr = process.communicate()
        print("remaining stdout:", stdout, "stderr:", stderr, flush=True)


run(sys.argv[1], sys.argv[2:])
