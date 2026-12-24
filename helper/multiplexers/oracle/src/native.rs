//! Pure independent native references. Only generated shape constants are shared with the implementation.
pub mod tmux;
pub mod herdr;
#[derive(Debug)]
pub struct Error {message:String}
fn error(message:impl Into<String>)->Error {Error {message:message.into()}}
