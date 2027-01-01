//! `ssl:nera_native/2`: the TLS connection core ([`crate::tls`]) as an
//! owned native resource. Arguments are binaries, small integers and lists of
//! binaries only, so no op decodes a nested Erlang structure; `ssl.erl`
//! turns options into that flat form.
//!
//! A connection is one resource shared by every process that holds its handle.
//! Its mutex serializes the steps, and the last handle to drop frees it.

use super::helpers::{binary_data_bits, iodata_to_bytes, raise_badarg, with_ctx_heap};
use crate::atom_table::{global_atom_table, ATOM_FALSE, ATOM_TRUE};
use crate::heap::ProcessHeap;
use crate::process::ProcessContext;
use crate::resource::{self, owned_from_term, ReferenceResource};
use crate::term::{ErlTerm, ReferenceKind};
use crate::tls::{ClientParams, Failure, KeyKind, ServerParams, TlsCore, Version};
use std::sync::Mutex;

pub(crate) struct TlsConn {
    core: Mutex<TlsCore>,
    /// Registry id carried by every handle; see `resource::new_owned`.
    id: u64,
}

// SAFETY: this is the sole native type associated with this resource kind.
unsafe impl ReferenceResource for TlsConn {
    const KIND: ReferenceKind = ReferenceKind::Tls;
    const OWNED: bool = true;
    fn owned_id(&self) -> u64 {
        self.id
    }
}

impl Drop for TlsConn {
    fn drop(&mut self) {
        resource::release(self.id);
    }
}

unsafe fn bytes_of(term: ErlTerm) -> Option<Vec<u8>> {
    let (ptr, bits) = binary_data_bits(term)?;
    (bits % 8 == 0).then(|| std::slice::from_raw_parts(ptr, bits / 8).to_vec())
}

unsafe fn binary_list(term: ErlTerm) -> Option<Vec<Vec<u8>>> {
    let mut out = Vec::new();
    let mut cursor = term;
    while let Some(cell) = cursor.as_cons_ptr() {
        out.push(bytes_of((*cell).head)?);
        cursor = (*cell).tail;
    }
    cursor.is_nil().then_some(out)
}

unsafe fn list_items(term: ErlTerm) -> Option<Vec<ErlTerm>> {
    let mut out = Vec::new();
    let mut cursor = term;
    while let Some(cell) = cursor.as_cons_ptr() {
        out.push((*cell).head);
        cursor = (*cell).tail;
    }
    cursor.is_nil().then_some(out)
}

fn atom(name: &str) -> ErlTerm {
    ErlTerm::atom(global_atom_table().intern(name))
}

fn boolean(value: bool) -> ErlTerm {
    ErlTerm::atom(if value { ATOM_TRUE } else { ATOM_FALSE })
}

fn bin(heap: &mut ProcessHeap, bytes: &[u8]) -> ErlTerm {
    heap.alloc_binary_auto(bytes)
}

/// `{error, Out, Alert, Text, FromPeer, Plain}`: what to still send, the alert's
/// name, its text, whether the peer raised it, and a list of the plaintext
/// records that were complete before the failure, oldest first, one binary per
/// TLS record. A caller delivers them before it reports the error.
fn failure_term(heap: &mut ProcessHeap, f: &Failure) -> u64 {
    let mut plain = ErlTerm::nil();
    for record in f.plain.iter().rev() {
        let item = bin(heap, record);
        plain = heap.alloc_cons(item, plain);
    }
    let items = [
        atom("error"),
        bin(heap, &f.out),
        atom(&f.alert),
        bin(heap, f.text.as_bytes()),
        boolean(f.from_peer),
        plain,
    ];
    heap.alloc_tuple(&items).0
}

fn selected_versions(bits: i64) -> Vec<Version> {
    let mut selected = Vec::new();
    if bits & 1 != 0 {
        selected.push(Version::Tls12);
    }
    if bits & 2 != 0 {
        selected.push(Version::Tls13);
    }
    selected
}

fn selected_suites(suites: Vec<Vec<u8>>) -> Option<Option<Vec<String>>> {
    if suites.is_empty() {
        Some(None)
    } else {
        suites
            .into_iter()
            .map(String::from_utf8)
            .collect::<Result<Vec<_>, _>>()
            .ok()
            .map(Some)
    }
}

unsafe fn core_result(ctx: *mut ProcessContext, result: Result<TlsCore, String>) -> u64 {
    match result {
        Ok(core) => {
            let conn = resource::new_owned(|id| TlsConn {
                core: Mutex::new(core),
                id,
            });
            with_ctx_heap(ctx, |heap| {
                let handle = heap.alloc_resource(conn);
                heap.alloc_tuple(&[atom("ok"), handle]).0
            })
        }
        Err(reason) => with_ctx_heap(ctx, |heap| {
            heap.alloc_tuple(&[atom("error"), atom(&reason)]).0
        }),
    }
}

unsafe fn client(ctx: *mut ProcessContext, args: &[ErlTerm]) -> u64 {
    let [name, flags, roots, versions, alpn, chain, key_kind, key, suites] = args else {
        return raise_badarg(ctx);
    };
    let (Some(name), Some(flags), Some(roots), Some(versions), Some(alpn), Some(chain)) = (
        bytes_of(*name),
        flags.as_small_int(),
        binary_list(*roots),
        versions.as_small_int(),
        binary_list(*alpn),
        binary_list(*chain),
    ) else {
        return raise_badarg(ctx);
    };
    let (Some(kind), Some(key), Some(suites)) = (
        key_kind.as_small_int(),
        bytes_of(*key),
        binary_list(*suites),
    ) else {
        return raise_badarg(ctx);
    };
    let Ok(server_name) = String::from_utf8(name) else {
        return raise_badarg(ctx);
    };
    let identity = match kind {
        0 => None,
        1 => Some((chain, KeyKind::Pkcs1, key)),
        2 => Some((chain, KeyKind::Sec1, key)),
        3 => Some((chain, KeyKind::Pkcs8, key)),
        _ => return raise_badarg(ctx),
    };
    let Some(suites) = selected_suites(suites) else {
        return raise_badarg(ctx);
    };
    let params = ClientParams {
        server_name,
        sni: flags & 1 != 0,
        verify: flags & 2 != 0,
        check_name: flags & 4 != 0,
        roots,
        versions: selected_versions(versions),
        alpn,
        identity,
        suites,
    };
    core_result(ctx, TlsCore::client(&params))
}

unsafe fn server(ctx: *mut ProcessContext, args: &[ErlTerm]) -> u64 {
    let [flags, roots, versions, alpn, chain, key_kind, key, suites] = args else {
        return raise_badarg(ctx);
    };
    let (
        Some(flags),
        Some(roots),
        Some(versions),
        Some(alpn),
        Some(chain),
        Some(kind),
        Some(key),
        Some(suites),
    ) = (
        flags.as_small_int(),
        binary_list(*roots),
        versions.as_small_int(),
        binary_list(*alpn),
        binary_list(*chain),
        key_kind.as_small_int(),
        bytes_of(*key),
        binary_list(*suites),
    )
    else {
        return raise_badarg(ctx);
    };
    let kind = match kind {
        1 => KeyKind::Pkcs1,
        2 => KeyKind::Sec1,
        3 => KeyKind::Pkcs8,
        _ => return raise_badarg(ctx),
    };
    let Some(suites) = selected_suites(suites) else {
        return raise_badarg(ctx);
    };
    let params = ServerParams {
        roots,
        verify: flags & 1 != 0,
        require_client_cert: flags & 2 != 0,
        versions: selected_versions(versions),
        alpn,
        identity: (chain, kind, key),
        suites,
    };
    core_result(ctx, TlsCore::server(&params))
}

/// ssl:nera_native(Op, Args). A handle that is not a connection raises
/// badarg, like every wrong argument.
///
/// # Safety
/// `ctx` must be the live process context and the terms its live arguments.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_tls_native(
    ctx: *mut ProcessContext,
    op_term: u64,
    args_term: u64,
) -> u64 {
    let atoms = global_atom_table();
    let Some(op) = ErlTerm(op_term)
        .as_atom_id()
        .and_then(|id| atoms.resolve(id))
    else {
        return raise_badarg(ctx);
    };
    let Some(args) = list_items(ErlTerm(args_term)) else {
        return raise_badarg(ctx);
    };
    if op == "client" {
        return client(ctx, &args);
    }
    if op == "server" {
        return server(ctx, &args);
    }
    if op == "client_hello" {
        let [data] = args.as_slice() else {
            return raise_badarg(ctx);
        };
        let Some(data) = bytes_of(*data) else {
            return raise_badarg(ctx);
        };
        return with_ctx_heap(ctx, |heap| match crate::tls::client_hello(&data) {
            Ok(None) => atom("more").0,
            Ok(Some(hello)) => {
                let name = hello
                    .server_name
                    .as_ref()
                    .map_or_else(|| atom("undefined"), |s| bin(heap, s.as_bytes()));
                let alpn = match hello.alpn {
                    Some(protocols) => {
                        let mut bytes = Vec::new();
                        for protocol in protocols {
                            bytes.push(protocol.len() as u8);
                            bytes.extend(protocol);
                        }
                        bin(heap, &bytes)
                    }
                    None => atom("undefined"),
                };
                heap.alloc_tuple(&[atom("ok"), name, alpn]).0
            }
            Err(_) => atom("error").0,
        });
    }
    let Some(conn) = args.first().and_then(|t| owned_from_term::<TlsConn>(*t)) else {
        return raise_badarg(ctx);
    };
    let mut core = conn.core.lock().unwrap_or_else(|e| e.into_inner());
    match (op.as_str(), &args[1..]) {
        ("flush", []) => {
            let out = core.flush();
            with_ctx_heap(ctx, |heap| bin(heap, &out).0)
        }
        ("close_notify", []) => {
            let out = core.close_notify();
            with_ctx_heap(ctx, |heap| bin(heap, &out).0)
        }
        ("feed", [data]) => {
            let Some(data) = iodata_to_bytes(*data) else {
                return raise_badarg(ctx);
            };
            let result = core.feed(&data);
            with_ctx_heap(ctx, |heap| match result {
                Ok(step) => {
                    let flags = i64::from(step.handshake_done) | i64::from(step.peer_closed) << 1;
                    let mut plain = ErlTerm::nil();
                    for record in step.plain.iter().rev() {
                        let item = bin(heap, record);
                        plain = heap.alloc_cons(item, plain);
                    }
                    let items = [
                        atom("ok"),
                        plain,
                        bin(heap, &step.out),
                        ErlTerm::small_int(flags),
                    ];
                    heap.alloc_tuple(&items).0
                }
                Err(f) => failure_term(heap, &f),
            })
        }
        ("write", [data]) => {
            let Some(data) = iodata_to_bytes(*data) else {
                return raise_badarg(ctx);
            };
            let result = core.write(&data);
            with_ctx_heap(ctx, |heap| match result {
                Ok(out) => {
                    let items = [atom("ok"), bin(heap, &out)];
                    heap.alloc_tuple(&items).0
                }
                Err(f) => failure_term(heap, &f),
            })
        }
        ("info", []) => {
            let info = core.info();
            with_ctx_heap(ctx, |heap| {
                let Some(info) = info else {
                    return atom("undefined").0;
                };
                let alpn = match &info.alpn {
                    Some(p) => bin(heap, p),
                    None => atom("undefined"),
                };
                let mut certs = ErlTerm::nil();
                for der in info.peer_certs.iter().rev() {
                    let item = bin(heap, der);
                    certs = heap.alloc_cons(item, certs);
                }
                let items = [
                    atom(info.version),
                    bin(heap, info.suite.as_bytes()),
                    alpn,
                    certs,
                ];
                heap.alloc_tuple(&items).0
            })
        }
        _ => raise_badarg(ctx),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_connection_leaves_the_registry() {
        let params = ClientParams {
            server_name: "localhost".into(),
            sni: true,
            verify: false,
            check_name: false,
            roots: vec![],
            versions: vec![Version::Tls13],
            alpn: vec![],
            identity: None,
            suites: None,
        };
        let conn = resource::new_owned(|id| TlsConn {
            core: Mutex::new(TlsCore::client(&params).unwrap()),
            id,
        });
        let id = conn.owned_id();
        assert!(resource::is_registered(id));
        drop(conn);
        assert!(!resource::is_registered(id));
    }
}
