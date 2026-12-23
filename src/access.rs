use crate::{config::Forward, kube::Query};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Reason {
    Forbidden,
    Unauthorized,
}

impl Reason {
    fn detect(stderr: &str) -> Option<Self> {
        for line in stderr.lines().rev() {
            let lower = line.trim().to_ascii_lowercase();
            let text = lower.as_str();
            let status = |name: &str| text.split([':', '(', ')']).any(|part| part.trim() == name);
            if status("unauthorized")
                || text.contains("401 unauthorized")
                || text.contains("http 401")
                || text.contains("you must be logged in to the server")
                || text.contains("the server has asked for the client to provide credentials")
            {
                return Some(Self::Unauthorized);
            }
            if status("forbidden")
                || text.contains("403 forbidden")
                || text.contains("http 403")
                || text.contains("is forbidden")
                // An upgrade failure may only include the Kubernetes Status message.
                || text.contains("cannot perform this action")
                || (text.contains("user \"") && text.contains(" cannot ") && text.contains(" resource \""))
            {
                return Some(Self::Forbidden);
            }
        }
        None
    }
}

/// Keep only the operation and its scope. Authentication tools can print
/// credentials and other sensitive details to stderr.
#[derive(Clone, Debug, thiserror::Error)]
#[error("{message}  {hint}")]
pub struct AccessError {
    pub message: String,
    pub hint: &'static str,
    pub warning: bool,
}

impl AccessError {
    pub fn lookup(query: &Query, context: &str, namespace: &str, stderr: &str) -> Option<Self> {
        let reason = Reason::detect(stderr)?;
        let operation = match query {
            Query::CurrentContext | Query::Contexts => return None,
            Query::Namespaces => format!("list namespaces · {context} (cluster)"),
            Query::Targets(kind) => format!("list {}s · {context} / {namespace}", kind.resource()),
            Query::Ports(kind, name) => {
                format!("get {}/{name} · {context} / {namespace}", kind.resource())
            }
        };
        Some(Self::new(reason, operation, false))
    }

    pub fn forward(f: &Forward, stderr: &str) -> Option<Self> {
        let reason = Reason::detect(stderr)?;
        let operation = format!(
            "port-forward {}/{} · {} / {}",
            f.kind.resource(),
            f.target,
            f.context,
            f.namespace
        );
        Some(Self::new(reason, operation, true))
    }

    fn new(reason: Reason, operation: String, forwarding: bool) -> Self {
        let (level, hint) = match (reason, forwarding) {
            (Reason::Forbidden, false) => ("WARN", "Check RBAC or press Esc to enter manually."),
            (Reason::Forbidden, true) => (
                "ERROR",
                "Check target access and pods/portforward permissions.",
            ),
            (Reason::Unauthorized, _) => ("ERROR", "Check kubectl credentials and sign in again."),
        };
        Self {
            message: format!("[{level}] {reason:?} · {operation}"),
            hint,
            warning: reason == Reason::Forbidden && !forwarding,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_server_errors_without_matching_resource_names_or_local_errors() {
        for text in [
            "Error from server (Forbidden): pods is forbidden",
            "error: unable to upgrade connection: Forbidden",
            "error: unable to upgrade connection: User \"test\" cannot perform this action",
            "User \"test\" cannot create resource \"pods/portforward\"",
            "Forbidden: cannot list pods",
            "unexpected response: 403 Forbidden",
        ] {
            assert_eq!(Reason::detect(text), Some(Reason::Forbidden), "{text}");
        }
        for text in [
            "error: You must be logged in to the server",
            "warning: old credentials\nError from server (Unauthorized): Unauthorized",
            "HTTP 401",
        ] {
            assert_eq!(Reason::detect(text), Some(Reason::Unauthorized), "{text}");
        }
        for text in [
            "Error from server (NotFound): pods \"forbidden\" not found",
            "error: context \"unauthorized\" does not exist",
            "error: loading config: permission denied",
            "dial tcp: i/o timeout",
            "address already in use",
            "error: unable to upgrade connection: connection reset by peer",
        ] {
            assert_eq!(Reason::detect(text), None, "{text}");
        }
    }
}
