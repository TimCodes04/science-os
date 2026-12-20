pub mod daemon;
pub mod http;
pub mod mcp;
pub mod rpc;

pub use daemon::serve_unix_daemon;
pub use http::{serve_http, HttpServerConfig};
pub use mcp::serve_mcp_stdio;
pub use rpc::{dispatch_rpc, JsonRpcError, JsonRpcRequest, JsonRpcResponse};
