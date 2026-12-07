//! Independent native reference retained from Git 57d58c2a84e110f29a6104001beec10cd0365614, `helper/multiplexers/herdr/src/base64.rs`.
//! Original source SHA256 fa8538d95faf0c848e94476fe1e9a4cbd8d4f08a69be6dc1a28a6572a2eb2361.
use super::{error,Error};
const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
pub fn decode(text: &str) -> Result<Vec<u8>, Error> {
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return Err(error("Invalid herdr terminal frame."));
    }
    let mut output = Vec::with_capacity(bytes.len() / 4 * 3);
    for (index, chunk) in bytes.chunks(4).enumerate() {
        let mut word = 0u32;
        let mut padding = 0;
        for (i, b) in chunk.iter().enumerate() {
            let value = if *b == b'=' && i >= 2 && index + 1 == bytes.len() / 4 {
                padding += 1;
                0
            } else {
                if padding != 0 {
                    return Err(error("Invalid herdr terminal frame."));
                }
                BASE64
                    .iter()
                    .position(|v| v == b)
                    .ok_or_else(|| error("Invalid herdr terminal frame."))? as u32
            };
            word = (word << 6) | value;
        }
        for i in 0..3 - padding {
            output.push((word >> (16 - i * 8)) as u8);
        }
    }
    Ok(output)
}
