"""Compare the Cowboy plain-HTTP lifecycle on native Nera and BEAM."""

import concurrent.futures
import http.client
import select
import socket
import subprocess
import sys
import threading
import time


def run(command):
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
        assert len(fields) == 3 and fields[0] == "ready", line
        port, control_port = map(int, fields[1:])
        print("startup seconds:", round(time.monotonic() - start, 3), flush=True)

        client = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
        for i in range(100):
            client.request("GET", "/")
            response = client.getresponse()
            body = response.read()
            assert (response.status, body) == (200, b"Hello from Nera\n"), (i, response.status, body)
            assert client.sock is not None, ("connection closed", i)
            if i == 0:
                first = client.sock
            assert client.sock is first, ("connection changed", i)
        print("100 sequential, same connection: ok", flush=True)

        client.request("GET", "/missing")
        response = client.getresponse()
        response.read()
        assert response.status == 404
        assert client.sock is not None and client.sock is first, "connection closed after 404"
        print("unknown path: 404", flush=True)

        barrier = threading.Barrier(20)

        def request(i):
            connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
            try:
                connection.connect()
                barrier.wait(timeout=10)
                connection.request("GET", "/")
                response = connection.getresponse()
                body = response.read()
                assert (response.status, body) == (200, b"Hello from Nera\n"), (i, response.status, body)
                assert connection.sock is not None, ("concurrent connection closed", i)
                return connection
            except BaseException:
                connection.close()
                raise

        with concurrent.futures.ThreadPoolExecutor(max_workers=20) as pool:
            concurrent_clients = list(pool.map(request, range(20)))
        print("20 concurrent clients: ok", flush=True)

        control = socket.create_connection(("127.0.0.1", control_port), timeout=5)
        control.settimeout(10)
        control.sendall(b"stop")
        reply = bytearray()
        while len(reply) < 7:
            chunk = control.recv(7 - len(reply))
            assert chunk, "control connection closed before stop returned"
            reply.extend(chunk)
        assert reply == b"stopped", reply
        assert process.poll() is None, "server exited before socket checks"
        for connection in [client, *concurrent_clients]:
            connection.sock.settimeout(5)
            assert connection.sock.recv(1) == b"", "connection remains open"
            connection.close()
        try:
            unexpected = socket.create_connection(("127.0.0.1", port), timeout=1)
        except (ConnectionRefusedError, ConnectionResetError):
            pass
        else:
            unexpected.close()
            raise AssertionError("listener still accepting")
        print("stop returned ok, 21 connections closed, listener closed: ok", flush=True)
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


run(sys.argv[1:])
