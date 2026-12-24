//! The SSH crate's private iOS SDK binding. The app never calls this signing interface.
use crate::client::{Code, Failure};
use std::{ffi::c_void, ptr::NonNull};

type Receive = extern "C" fn(*mut c_void, *const u8, usize, i32);
unsafe extern "C" {
    fn dispatch_ssh_key_open(reference: *const u8, count: usize) -> *mut c_void;
    fn dispatch_ssh_key_public(key: *mut c_void, context: *mut c_void, receive: Receive);
    fn dispatch_ssh_key_sign(key: *mut c_void, data: *const u8, count: usize, context: *mut c_void, receive: Receive);
    fn dispatch_ssh_key_free(key: *mut c_void);
    fn dispatch_ssh_ed25519_public(seed: *const u8, key: *mut u8) -> i32;
}

/// The public key of an Ed25519 seed, from CryptoKit (`client/ed25519.rs`: the phone's build has no curve code of its
/// own).
pub(crate) fn ed25519_public(seed: &[u8; 32]) -> Option<[u8; 32]> {
    let mut key = [0; 32];
    // SAFETY: 32 readable bytes and 32 writable ones, as the SDK binding reads and fills.
    (unsafe { dispatch_ssh_ed25519_public(seed.as_ptr(), key.as_mut_ptr()) } == 1).then_some(key)
}

#[derive(Default)]
struct Answer { bytes: Vec<u8>, code: i32 }
extern "C" fn receive(context: *mut c_void, bytes: *const u8, count: usize, code: i32) {
    // The SDK calls back synchronously with borrowed bytes; copy before it returns.
    let answer = unsafe { &mut *context.cast::<Answer>() };
    if count != 0 { answer.bytes = unsafe { std::slice::from_raw_parts(bytes, count) }.to_vec(); }
    answer.code = code;
}

pub(crate) struct Key(NonNull<c_void>);
// The public CryptoKit private-key type is Sendable; calls only borrow its immutable value.
unsafe impl Send for Key {}
unsafe impl Sync for Key {}
impl Key {
    pub fn open(reference: &[u8]) -> Result<Self, Failure> {
        let key = unsafe { dispatch_ssh_key_open(reference.as_ptr(), reference.len()) };
        NonNull::new(key).map(Self).ok_or_else(|| Failure::new(Code::InvalidKey, "The hardware key could not be opened"))
    }
    fn read(&self, call: impl FnOnce(*mut c_void, Receive)) -> Result<Vec<u8>, Failure> {
        let mut answer = Answer::default();
        call((&mut answer as *mut Answer).cast(), receive);
        match answer.code {
            0 => Ok(answer.bytes),
            -7 => Err(Failure::new(Code::Cancelled, "Authentication was cancelled")),
            _ => Err(Failure::new(Code::AuthFailed, "The hardware key could not sign")),
        }
    }
    pub fn public(&self) -> Result<Vec<u8>, Failure> {
        self.read(|context, receive| unsafe { dispatch_ssh_key_public(self.0.as_ptr(), context, receive) })
    }
    pub fn sign(&self, data: &[u8]) -> Result<Vec<u8>, Failure> {
        self.read(|context, receive| unsafe { dispatch_ssh_key_sign(self.0.as_ptr(), data.as_ptr(), data.len(), context, receive) })
    }
}
impl Drop for Key { fn drop(&mut self) { unsafe { dispatch_ssh_key_free(self.0.as_ptr()) } } }
