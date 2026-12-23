//! Ways to talk to a science-os node: MCP over stdio for agents, a Unix socket
//! for local tools, and HTTP for everyone else. All three use the same methods.

mod http;
mod local;
mod methods;
mod schema;

pub use http::{serve_http, HttpServerConfig, Server};
#[cfg(unix)]
pub use local::serve_unix_daemon;
pub use local::serve_mcp_stdio;
pub use methods::{dispatch, Caller, RpcError};
pub use schema::tools;
