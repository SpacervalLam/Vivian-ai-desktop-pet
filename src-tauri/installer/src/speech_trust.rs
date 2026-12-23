//! The elevated entry point accepts no file, URL, store or certificate from its caller.
//! Only local sparse builds contain a DER certificate. Normal and CA-signed builds embed zero bytes.
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0},
        Security::Cryptography::*,
        System::Threading::{WaitForSingleObject, INFINITE},
        UI::Shell::{
            ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
        },
    },
};

const CERT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/setup.cer"));
const SWITCH: &str = "--trust-vivian-speech-certificate";

fn access_certificate(add: bool) -> bool {
    if CERT.is_empty() {
        return false;
    }
    let mut flags = CERT_OPEN_STORE_FLAGS(CERT_SYSTEM_STORE_LOCAL_MACHINE);
    if !add {
        flags |= CERT_STORE_READONLY_FLAG | CERT_STORE_OPEN_EXISTING_FLAG;
    }
    // Only a leaf certificate in TrustedPeople. Never install a trusted root.
    unsafe {
        let Ok(store) = CertOpenStore(
            CERT_STORE_PROV_SYSTEM_W,
            X509_ASN_ENCODING,
            None,
            flags,
            Some(w!("TrustedPeople").as_ptr().cast()),
        ) else {
            return false;
        };
        let result = check_or_add(store, add);
        let _ = CertCloseStore(Some(store), 0);
        result
    }
}

pub fn handle_elevated_entry() {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() == Some(std::ffi::OsStr::new(SWITCH)) {
        let ok = args.next().is_none() && access_certificate(true);
        std::process::exit(if ok { 0 } else { 1 });
    }
}

pub fn needs_approval() -> bool {
    !CERT.is_empty() && !access_certificate(false)
}

// Launch only the small certificate operation with UAC. The per-user setup and
// Add-AppxPackage must continue as the original user, including for alternate admin accounts.
pub fn request_approval() -> bool {
    use std::os::windows::ffi::OsStrExt;
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let file: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    let args: Vec<u16> = SWITCH.encode_utf16().chain([0]).collect();
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: 1,
        ..Default::default()
    };
    unsafe {
        if ShellExecuteExW(&mut info).is_err() || info.hProcess.is_invalid() {
            return false;
        }
        let finished = WaitForSingleObject(info.hProcess, INFINITE) == WAIT_OBJECT_0;
        let _ = CloseHandle(info.hProcess);
        finished && access_certificate(false)
    }
}

unsafe fn check_or_add(store: HCERTSTORE, add: bool) -> bool {
    let cert = CertCreateCertificateContext(X509_ASN_ENCODING, CERT);
    if cert.is_null() {
        return false;
    }
    let found = CertFindCertificateInStore(
        store,
        X509_ASN_ENCODING,
        0,
        CERT_FIND_EXISTING,
        Some(cert.cast()),
        None,
    );
    let _ = CertFreeCertificateContext(Some(cert));
    if found.is_null() {
        return add
            && CertAddEncodedCertificateToStore(
                Some(store),
                X509_ASN_ENCODING,
                CERT,
                CERT_STORE_ADD_NEW,
                None,
            )
            .is_ok();
    }
    // An issuer/serial match alone is insufficient. Compare the complete DER.
    let exact =
        std::slice::from_raw_parts((*found).pbCertEncoded, (*found).cbCertEncoded as usize) == CERT;
    let _ = CertFreeCertificateContext(Some(found));
    exact
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn certificate_is_optional_and_idempotent_in_memory() {
        unsafe {
            let store = CertOpenStore(
                CERT_STORE_PROV_MEMORY,
                X509_ASN_ENCODING,
                None,
                CERT_OPEN_STORE_FLAGS(0),
                None,
            )
            .unwrap();
            assert!(!check_or_add(store, false));
            assert_eq!(check_or_add(store, true), !CERT.is_empty());
            assert_eq!(check_or_add(store, false), !CERT.is_empty());
            assert_eq!(check_or_add(store, true), !CERT.is_empty());
            CertCloseStore(Some(store), 0).unwrap();
        }
    }
}
