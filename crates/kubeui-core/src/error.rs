use std::fmt;

/// Errors that the API layer can turn into HTTP status codes.
#[derive(Debug)]
pub enum Error {
    /// Could not read or parse the kubeconfig.
    Kubeconfig(String),
    /// The cluster rejected a request.
    Kube(Box<kube::Error>),
    /// Local IO problem.
    Io(std::io::Error),
    /// Bad client input (namespace or pod name that is not a DNS label).
    BadRequest(String),
    /// Object does not exist.
    NotFound(String),
    /// The object exists but the request is not allowed.
    Forbidden(String),
    /// Metrics could not be read from any source.
    MetricsUnavailable(String),
    /// Upstream returned something we could not decode.
    Decode(String),
    /// The server has not finished its first snapshot yet.
    NotReady,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Kubeconfig(m) => write!(f, "kubeconfig: {m}"),
            Self::Kube(e) => write!(f, "cluster: {e}"),
            Self::Io(e) => write!(f, "io: {e}"),
            Self::BadRequest(m) => write!(f, "bad request: {m}"),
            Self::NotFound(m) => write!(f, "not found: {m}"),
            Self::Forbidden(m) => write!(f, "forbidden: {m}"),
            Self::MetricsUnavailable(m) => write!(f, "metrics unavailable: {m}"),
            Self::Decode(m) => write!(f, "decode: {m}"),
            Self::NotReady => write!(f, "snapshot not ready"),
        }
    }
}

impl std::error::Error for Error {}

impl From<kube::Error> for Error {
    fn from(e: kube::Error) -> Self {
        // 404 and 403 are the cases the HTTP layer must distinguish.
        if let kube::Error::Api(ref resp) = e {
            let message = summarize(&e);
            return match resp.code {
                404 => Self::NotFound(message),
                403 => Self::Forbidden(message),
                400 => Self::BadRequest(message),
                _ => Self::Kube(Box::new(e)),
            };
        }
        Self::Kube(Box::new(e))
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Decode(e.to_string())
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Compact one-line rendering of a kube error, without the `Status` debug dump.
///
/// `kube::Error::Api`'s own `Display` includes the whole status struct, which is
/// unreadable in a UI tooltip. This keeps just the server's message.
pub fn summarize(e: &kube::Error) -> String {
    match e {
        kube::Error::Api(resp) => {
            let message = resp.message.trim();
            if message.is_empty() {
                format!("API error {}", resp.code)
            } else if resp.code >= 400 {
                format!("{message} (HTTP {})", resp.code)
            } else {
                message.to_string()
            }
        }
        other => other.to_string(),
    }
}
