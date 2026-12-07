//! Native I/O values use the same generated SystemValue tree as the app. No private value codec.
pub use messages::value::*;
use std::io;

fn invalid() -> io::Error { io::ErrorKind::InvalidData.into() }

pub fn error(error: &io::Error) -> Vec<u8> {
    map(vec![
        ("errno",errno(error).map_or_else(null,|n|signed(n.into()))),
        ("code",text(&format!("{:?}",error.kind()))),("message",text(&error.to_string())),("os",text(std::env::consts::OS)),
    ]).encoded()
}

pub fn failure(bytes: &[u8]) -> io::Result<io::Error> {
    let owned=read(bytes)?;let value=view(&owned);
    let os=value.get("os").and_then(View::string).ok_or_else(invalid)?;
    if let Some(number)=value.get("errno").and_then(View::signed) {return Ok(recorded(i32::try_from(number).map_err(|_|invalid())?,os))}
    macro_rules! kinds { ($($name:ident),*) => { match value.get("code").and_then(View::string).ok_or_else(invalid)? {$(stringify!($name)=>io::ErrorKind::$name,)*_=>return Err(invalid())} }; }
    let kind=kinds!(NotFound,PermissionDenied,ConnectionRefused,ConnectionReset,HostUnreachable,NetworkUnreachable,ConnectionAborted,NotConnected,AddrInUse,AddrNotAvailable,NetworkDown,BrokenPipe,AlreadyExists,WouldBlock,NotADirectory,IsADirectory,DirectoryNotEmpty,ReadOnlyFilesystem,StaleNetworkFileHandle,InvalidInput,InvalidData,TimedOut,WriteZero,StorageFull,NotSeekable,QuotaExceeded,FileTooLarge,ResourceBusy,ExecutableFileBusy,Deadlock,CrossesDevices,TooManyLinks,InvalidFilename,ArgumentListTooLong,Interrupted,Unsupported,UnexpectedEof,OutOfMemory,Other);
    Ok(io::Error::new(kind,value.get("message").and_then(View::string).ok_or_else(invalid)?.to_owned()))
}

const ERRNO: [(&str, i32, i32, &str, &str); 60] = [
    ("ENXIO", 6, 6, "Device not configured", "No such device or address"),
    ("EDEADLK", 11, 35, "Resource deadlock avoided", "Resource deadlock avoided"),
    ("EBUSY", 16, 16, "Resource busy", "Device or resource busy"),
    ("EXDEV", 18, 18, "Cross-device link", "Invalid cross-device link"),
    ("ENODEV", 19, 19, "Operation not supported by device", "No such device"),
    ("ERANGE", 34, 34, "Result too large", "Numerical result out of range"),
    ("EAGAIN", 35, 11, "Resource temporarily unavailable", "Resource temporarily unavailable"),
    ("EINPROGRESS", 36, 115, "Operation now in progress", "Operation now in progress"),
    ("EALREADY", 37, 114, "Operation already in progress", "Operation already in progress"),
    ("ENOTSOCK", 38, 88, "Socket operation on non-socket", "Socket operation on non-socket"),
    ("EDESTADDRREQ", 39, 89, "Destination address required", "Destination address required"),
    ("EMSGSIZE", 40, 90, "Message too long", "Message too long"),
    ("EPROTOTYPE", 41, 91, "Protocol wrong type for socket", "Protocol wrong type for socket"),
    ("ENOPROTOOPT", 42, 92, "Protocol not available", "Protocol not available"),
    ("EPROTONOSUPPORT", 43, 93, "Protocol not supported", "Protocol not supported"),
    ("ESOCKTNOSUPPORT", 44, 94, "Socket type not supported", "Socket type not supported"),
    ("EPFNOSUPPORT", 46, 96, "Protocol family not supported", "Protocol family not supported"),
    ("EAFNOSUPPORT", 47, 97, "Address family not supported by protocol family", "Address family not supported by protocol"),
    ("EADDRINUSE", 48, 98, "Address already in use", "Address already in use"),
    ("EADDRNOTAVAIL", 49, 99, "Can't assign requested address", "Cannot assign requested address"),
    ("ENETDOWN", 50, 100, "Network is down", "Network is down"),
    ("ENETUNREACH", 51, 101, "Network is unreachable", "Network is unreachable"),
    ("ENETRESET", 52, 102, "Network dropped connection on reset", "Network dropped connection on reset"),
    ("ECONNABORTED", 53, 103, "Software caused connection abort", "Software caused connection abort"),
    ("ECONNRESET", 54, 104, "Connection reset by peer", "Connection reset by peer"),
    ("ENOBUFS", 55, 105, "No buffer space available", "No buffer space available"),
    ("EISCONN", 56, 106, "Socket is already connected", "Transport endpoint is already connected"),
    ("ENOTCONN", 57, 107, "Socket is not connected", "Transport endpoint is not connected"),
    ("ESHUTDOWN", 58, 108, "Can't send after socket shutdown", "Cannot send after transport endpoint shutdown"),
    ("ETOOMANYREFS", 59, 109, "Too many references: can't splice", "Too many references: cannot splice"),
    ("ETIMEDOUT", 60, 110, "Operation timed out", "Connection timed out"),
    ("ECONNREFUSED", 61, 111, "Connection refused", "Connection refused"),
    ("ELOOP", 62, 40, "Too many levels of symbolic links", "Too many levels of symbolic links"),
    ("ENAMETOOLONG", 63, 36, "File name too long", "File name too long"),
    ("EHOSTDOWN", 64, 112, "Host is down", "Host is down"),
    ("EHOSTUNREACH", 65, 113, "No route to host", "No route to host"),
    ("ENOTEMPTY", 66, 39, "Directory not empty", "Directory not empty"),
    ("EUSERS", 68, 87, "Too many users", "Too many users"),
    ("EDQUOT", 69, 122, "Disc quota exceeded", "Disk quota exceeded"),
    ("ESTALE", 70, 116, "Stale NFS file handle", "Stale file handle"),
    ("EREMOTE", 71, 66, "Too many levels of remote in path", "Object is remote"),
    ("ENOLCK", 77, 37, "No locks available", "No locks available"),
    ("ENOSYS", 78, 38, "Function not implemented", "Function not implemented"),
    ("EOVERFLOW", 84, 75, "Value too large to be stored in data type", "Value too large for defined data type"),
    ("ECANCELED", 89, 125, "Operation canceled", "Operation canceled"),
    ("EIDRM", 90, 43, "Identifier removed", "Identifier removed"),
    ("ENOMSG", 91, 42, "No message of desired type", "No message of desired type"),
    ("EILSEQ", 92, 84, "Illegal byte sequence", "Invalid or incomplete multibyte or wide character"),
    ("EBADMSG", 94, 74, "Bad message", "Bad message"),
    ("EMULTIHOP", 95, 72, "EMULTIHOP (Reserved)", "Multihop attempted"),
    ("ENODATA", 96, 61, "No message available on STREAM", "No data available"),
    ("ENOLINK", 97, 67, "ENOLINK (Reserved)", "Link has been severed"),
    ("ENOSR", 98, 63, "No STREAM resources", "Out of streams resources"),
    ("ENOSTR", 99, 60, "Not a STREAM", "Device not a stream"),
    ("EPROTO", 100, 71, "Protocol error", "Protocol error"),
    ("ETIME", 101, 62, "STREAM ioctl timeout", "Timer expired"),
    ("EOPNOTSUPP", 102, 95, "Operation not supported on socket", "Operation not supported"),
    ("ENOTRECOVERABLE", 104, 131, "State not recoverable", "State not recoverable"),
    ("EOWNERDEAD", 105, 130, "Previous owner died", "Owner died"),
    ("ENOTSUP", 45, 95, "Operation not supported", "Operation not supported"),
];

/// A failure recorded on another system: this system's number for it, and the text the recording system gave it (the
/// helper writes error texts to its peers: replay writes what capture wrote).
#[derive(Clone, Debug)]
struct Foreign {
    errno: i32,
    text: String,
}

impl std::fmt::Display for Foreign {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for Foreign {}

/// A recorded errno as an error of this system: `os` is the recording's. Recorded on another system (macOS and Linux
/// number some errors differently and word some differently), it means the same error here and reads as recorded.
fn recorded(number: i32, os: &str) -> io::Error {
    let side = match (os, std::env::consts::OS) {
        ("macos", "linux") => 0,
        ("linux", "macos") => 1,
        _ => return io::Error::from_raw_os_error(number),
    };
    let numbers = |&(_, macos, linux, macos_text, linux_text): &(&str, i32, i32, &'static str, &'static str)| {
        if side == 0 { (macos, linux, macos_text) } else { (linux, macos, linux_text) }
    };
    let Some((_, here, text)) = ERRNO.iter().map(numbers).find(|(there, ..)| *there == number) else {
        return io::Error::from_raw_os_error(number);
    };
    let kind = io::Error::from_raw_os_error(here).kind();
    io::Error::new(kind, Foreign { errno: here, text: format!("{text} (os error {number})") })
}

/// An error's number on this system, also for a failure recorded on another one: what code compares with errno
/// constants instead of `raw_os_error`.
pub fn errno(error: &io::Error) -> Option<i32> {
    error.raw_os_error().or_else(|| error.get_ref()?.downcast_ref::<Foreign>().map(|foreign| foreign.errno))
}

