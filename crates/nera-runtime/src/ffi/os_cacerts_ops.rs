//! `pubkey_os_cacerts:nera_native/2`, the two places `public_key:cacerts_get/0`
//! needs the operating system itself: Windows' root certificate stores and
//! the macOS keychain export. Linux and the BSDs read bundle files from
//! Erlang.
use super::helpers::{binary_data_bits, raise_badarg, with_ctx_heap};
use crate::atom_table::global_atom_table;
use crate::process::ProcessContext;
use crate::term::*;

/// Output of `program export -t certs -f pemseq -k keychain`, or its exit
/// status when it fails. Standard error is left out: the PEM is all that is
/// read from it.
fn security_export(program: &str, keychain: &str) -> Result<Vec<u8>, i64> {
    let output = std::process::Command::new(program)
        .args(["export", "-t", "certs", "-f", "pemseq", "-k", keychain])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| e.raw_os_error().unwrap_or(-1) as i64)?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(output.status.code().unwrap_or(-1) as i64)
    }
}

/// DER certificates of the current user's and the machine's ROOT stores.
#[cfg(windows)]
fn windows_roots() -> Vec<Vec<u8>> {
    use windows_sys::Win32::Security::Cryptography::{
        CertCloseStore, CertEnumCertificatesInStore, CertOpenStore, CERT_STORE_OPEN_EXISTING_FLAG,
        CERT_STORE_PROV_SYSTEM_W, CERT_STORE_READONLY_FLAG, CERT_SYSTEM_STORE_CURRENT_USER,
        CERT_SYSTEM_STORE_LOCAL_MACHINE,
    };
    let name: Vec<u16> = "ROOT\0".encode_utf16().collect();
    let mut certs: Vec<Vec<u8>> = Vec::new();
    for location in [
        CERT_SYSTEM_STORE_CURRENT_USER,
        CERT_SYSTEM_STORE_LOCAL_MACHINE,
    ] {
        // SAFETY: the store handle is closed before leaving the block, and the
        // certificate context is only read until the next enumeration call.
        unsafe {
            let store = CertOpenStore(
                CERT_STORE_PROV_SYSTEM_W,
                0,
                0,
                location | CERT_STORE_READONLY_FLAG | CERT_STORE_OPEN_EXISTING_FLAG,
                name.as_ptr() as *const core::ffi::c_void,
            );
            if store.is_null() {
                continue;
            }
            let mut context = core::ptr::null();
            loop {
                context = CertEnumCertificatesInStore(store, context);
                if context.is_null() {
                    break;
                }
                let der = std::slice::from_raw_parts(
                    (*context).pbCertEncoded,
                    (*context).cbCertEncoded as usize,
                )
                .to_vec();
                if !certs.contains(&der) {
                    certs.push(der);
                }
            }
            CertCloseStore(store, 0);
        }
    }
    certs
}

#[cfg(not(windows))]
fn windows_roots() -> Vec<Vec<u8>> {
    Vec::new()
}

unsafe fn text(term: u64) -> Option<String> {
    let (ptr, bits) = binary_data_bits(ErlTerm(term))?;
    if bits % 8 != 0 {
        return None;
    }
    String::from_utf8(std::slice::from_raw_parts(ptr, bits / 8).to_vec()).ok()
}

/// pubkey_os_cacerts:nera_native/2 — `security_export` with `[Program,
/// Keychain]` answers `{ok, Pem}` or `{error, Status}`; `windows_roots` with
/// `[]` answers `[{x509_asn, Der}]`.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_pubkey_os_cacerts_native(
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
    let mut args = Vec::new();
    let mut cursor = ErlTerm(args_term);
    while let Some(cell) = cursor.as_cons_ptr() {
        match text((*cell).head.0) {
            Some(s) => args.push(s),
            None => return raise_badarg(ctx),
        }
        cursor = (*cell).tail;
    }
    match (op.as_str(), args.as_slice()) {
        ("security_export", [program, keychain]) => {
            let result = security_export(program, keychain);
            with_ctx_heap(ctx, |heap| match result {
                Ok(pem) => {
                    let bin = heap.alloc_binary_auto(&pem);
                    heap.alloc_tuple(&[ErlTerm::atom(atoms.intern("ok")), bin])
                        .0
                }
                Err(status) => {
                    heap.alloc_tuple(&[
                        ErlTerm::atom(atoms.intern("error")),
                        ErlTerm::small_int(status),
                    ])
                    .0
                }
            })
        }
        ("windows_roots", []) => {
            let certs = windows_roots();
            with_ctx_heap(ctx, |heap| {
                let tag = ErlTerm::atom(atoms.intern("x509_asn"));
                let mut list = ErlTerm::nil();
                for der in certs.iter().rev() {
                    let bin = heap.alloc_binary_auto(der);
                    let entry = heap.alloc_tuple(&[tag, bin]);
                    list = heap.alloc_cons(entry, list);
                }
                list.0
            })
        }
        _ => raise_badarg(ctx),
    }
}
