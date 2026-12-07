//! mosh mode: mosh's messages, state types and constants on top of the generic transport and synchronization. Every
//! stock limit and timer lives here (spec section 13); the generic layers take them as parameters.

pub mod connect;
pub mod input;
pub mod item;
pub mod message;
pub mod roaming;
pub mod session;
pub mod terminal;

pub use connect::{Connect, Key};
pub use input::{Input, Keys};
pub use item::Item;
pub use session::{Client, Drop, Server, Session};
pub use roaming::Roaming;
pub use terminal::{Screen, Terminal};

use crate::{sync, transport};

/// Largest decompressed message a stock peer accepts (spec 4.3).
pub const MESSAGE: usize = 4 << 20;
/// A server stops sending after this long without a fresh datagram from the client, ms (spec 3.7).
pub const DETACH: u64 = 40_000;
/// A client moves to a new source port after this long on one port without a round-trip success, ms (spec 3.7).
pub const HOP: u64 = 10_000;
/// Input processed this long ago counts as echoed, ms (spec 7.5).
pub const ECHO: u64 = 50;
/// Most random padding bytes per message (spec 5).
pub const PADDING: usize = 16;

/// Stock mosh's outer-layer constants (spec 3 and 4; [choice] values are stock's).
pub const TRANSPORT: transport::Config = transport::Config {
    stamp: 2,
    budget: BUDGET.unknown,
    receive: 2048,
    // Receiving several messages at once costs a stock sender nothing and survives reordering (spec 4.3, 13).
    slots: 4,
    // zlib's compressBound(MESSAGE): no stock message that inflates to at most MESSAGE is larger.
    message: MESSAGE + (MESSAGE >> 12) + (MESSAGE >> 14) + (MESSAGE >> 25) + 13,
    srtt: 1000,
    rto: (50, 1000),
    sample: 5000,
    fresh: 1000,
    congestion: 500,
    blocks: 1 << 47,
};

/// Send budgets (whole UDP payload): a 1280-byte path minus IPv4 or IPv6 and UDP headers, and the fallback before the
/// address family is known or after a send failed with "message too long" (spec 3.8).
pub struct Budget {
    pub ipv4: usize,
    pub ipv6: usize,
    pub unknown: usize,
}

pub const BUDGET: Budget = Budget { ipv4: 1280 - 28, ipv6: 1280 - 64, unknown: 500 };

/// Stock mosh's synchronization timers and caps (spec 6.6, 6.3, 6.8, 6.11); only the collection delay differs by role.
pub fn sync(role: transport::Role) -> sync::Config {
    sync::Config {
        interval: (20, 250),
        collect: if role == transport::Role::Client { 1 } else { 8 },
        ack: 100,
        heartbeat: 3000,
        active: 10_000,
        slack: 100,
        near: (1000, 99),
        sent: (32, 16),
        held: (1024, 15_000),
        shutdown: (16, 10_000),
    }
}
