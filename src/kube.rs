use std::{path::PathBuf, process::Stdio, time::Duration};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use tokio::{process::Command, time::timeout};

use crate::{
    access::AccessError,
    config::{Forward, Kind, validate_resource},
};

#[derive(Clone)]
pub struct Kubectl(pub PathBuf);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Permission {
    Allowed,
    Denied,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Permissions {
    pub services: Permission,
    pub pods: Permission,
    pub port_forward: Permission,
}

impl Default for Kubectl {
    fn default() -> Self {
        Self(
            if cfg!(windows) {
                "kubectl.exe"
            } else {
                "kubectl"
            }
            .into(),
        )
    }
}

#[derive(Debug)]
pub enum Query {
    CurrentContext,
    Contexts,
    Namespaces,
    Targets(Kind),
    Ports(Kind, String),
}

#[derive(Debug, PartialEq)]
pub struct Choice {
    pub value: String,
    pub label: String,
    pub context_namespace: Option<String>,
}

// Ask kubectl to merge KUBECONFIG and return only the fields the editor needs.
const CONTEXTS: &str = r#"jsonpath={.current-context}{"\n"}{range .contexts[*]}{.name}{"\t"}{.context.namespace}{"\n"}{end}"#;

impl Kubectl {
    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.0);
        cmd.kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }

    pub fn forward(&self, f: &Forward) -> Command {
        let mut cmd = self.command();
        cmd.arg(format!("--context={}", f.context))
            .arg(format!("--namespace={}", f.namespace))
            .args(["port-forward", "--address=127.0.0.1"])
            .arg(format!("{}/{}", f.kind.resource(), f.target))
            .arg(format!("{}:{}", f.local_port, f.remote_port));
        cmd
    }

    async fn can_i(&self, context: &str, namespace: &str, args: &[&str]) -> Permission {
        let mut cmd = self.command();
        cmd.arg(format!("--context={context}"))
            .arg(format!("--namespace={namespace}"))
            .arg("--request-timeout=5s")
            .args(["auth", "can-i"])
            .args(args);
        let Ok(Ok(output)) = timeout(Duration::from_secs(8), cmd.output()).await else {
            return Permission::Unknown;
        };
        // A denied review and a failed request can both exit with status 1.
        let answer = String::from_utf8_lossy(&output.stdout);
        match (output.status.code(), answer.split_whitespace().next()) {
            (Some(0), Some("yes")) => Permission::Allowed,
            (Some(0 | 1), Some("no")) => Permission::Denied,
            _ => Permission::Unknown,
        }
    }

    pub async fn permissions(&self, context: &str, namespace: &str) -> Permissions {
        let (services, pods, port_forward) = tokio::join!(
            self.can_i(context, namespace, &["list", "services"]),
            self.can_i(context, namespace, &["list", "pods"]),
            self.can_i(
                context,
                namespace,
                &["create", "pods", "--subresource=portforward"]
            ),
        );
        Permissions {
            services,
            pods,
            port_forward,
        }
    }

    pub async fn discover(
        &self,
        query: Query,
        context: &str,
        namespace: &str,
    ) -> Result<Vec<Choice>> {
        let mut cmd = self.command();
        if matches!(query, Query::CurrentContext | Query::Contexts) {
            cmd.args(["config", "view", "-o", CONTEXTS]);
        } else {
            ensure!(!context.trim().is_empty(), "Enter a context first");
            cmd.arg(format!("--context={context}"))
                .arg("--request-timeout=10s");
            if !matches!(query, Query::Namespaces) {
                validate_resource("Namespace", namespace, false)?;
                cmd.arg(format!("--namespace={namespace}"));
            }
            cmd.arg("get");
            match &query {
                Query::Namespaces => {
                    cmd.args(["namespaces", "-o", "name"]);
                }
                Query::Targets(kind) => {
                    cmd.args([kind.resource(), "-o", "name"]);
                }
                Query::Ports(kind, name) => {
                    validate_resource("Target", name, true)?;
                    cmd.args([kind.resource(), name, "-o", "json"]);
                }
                Query::CurrentContext | Query::Contexts => unreachable!(),
            }
        }
        let output = timeout(Duration::from_secs(15), cmd.output())
            .await
            .context("kubectl lookup timed out")?
            .context("Cannot run kubectl")?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if let Some(issue) = AccessError::lookup(&query, context, namespace, &stderr) {
                return Err(issue.into());
            }
            let message = clean(&stderr);
            ensure!(
                !message.is_empty(),
                "kubectl lookup failed ({})",
                output.status
            );
            anyhow::bail!("{message}");
        }
        match query {
            Query::CurrentContext | Query::Contexts => {
                return context_choices(
                    std::str::from_utf8(&output.stdout)?,
                    matches!(query, Query::CurrentContext),
                );
            }
            Query::Ports(kind, _) => return port_choices(kind, &output.stdout),
            _ => {}
        }
        let mut values: Vec<_> = String::from_utf8(output.stdout)?
            .lines()
            .filter(|s| !s.is_empty())
            .map(|line| {
                let name = line.rsplit('/').next().unwrap();
                Choice {
                    value: name.to_owned(),
                    label: name.to_owned(),
                    context_namespace: None,
                }
            })
            .collect();
        values.sort_by(|a, b| a.value.cmp(&b.value));
        Ok(values)
    }
}

fn context_choices(data: &str, current_only: bool) -> Result<Vec<Choice>> {
    let mut lines = data.lines();
    let current = lines.next().unwrap_or_default();
    let mut choices = Vec::new();
    for line in lines {
        let (name, namespace) = line.split_once('\t').context("Invalid kubectl context")?;
        if current_only && name != current {
            continue;
        }
        let namespace = if namespace.is_empty() {
            "default"
        } else {
            namespace
        };
        let marker = if name == current { "* " } else { "  " };
        choices.push(Choice {
            value: name.to_owned(),
            label: format!("{marker}{name}  ({namespace})"),
            context_namespace: Some(namespace.to_owned()),
        });
    }
    choices.sort_by(|a, b| a.value.cmp(&b.value));
    Ok(choices)
}

pub fn clean(line: &str) -> String {
    line.chars()
        .take(2048)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_owned()
}

#[derive(Deserialize)]
struct Resource {
    spec: Spec,
}

#[derive(Deserialize, Default)]
struct Spec {
    #[serde(default)]
    ports: Vec<Port>,
    #[serde(default)]
    containers: Vec<Container>,
}

#[derive(Deserialize)]
struct Container {
    #[serde(default)]
    ports: Vec<Port>,
}

#[derive(Deserialize)]
struct Port {
    #[serde(alias = "containerPort")]
    port: u16,
    name: Option<String>,
    protocol: Option<String>,
}

fn port_choices(kind: Kind, data: &[u8]) -> Result<Vec<Choice>> {
    let spec = serde_json::from_slice::<Resource>(data)?.spec;
    let mut ports = match kind {
        Kind::Service => spec.ports,
        Kind::Pod => spec.containers.into_iter().flat_map(|c| c.ports).collect(),
    };
    ports.retain(|port| port.protocol.as_deref().unwrap_or("TCP") == "TCP");
    ports.sort_by_key(|p| p.port);
    ports.dedup_by_key(|p| p.port);
    Ok(ports
        .into_iter()
        .map(|p| {
            let value = p.port.to_string();
            let label = p
                .name
                .map_or_else(|| value.clone(), |name| format!("{value} ({name})"));
            Choice {
                value,
                label,
                context_namespace: None,
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::sample;

    #[test]
    fn context_defaults_and_missing_current() {
        let data = "team/test cluster\r\nprod\tops\r\nteam/test cluster\t\r\n";
        let choices = context_choices(data, true).unwrap();
        assert_eq!(choices.len(), 1);
        assert_eq!(choices[0].value, "team/test cluster");
        assert_eq!(choices[0].context_namespace.as_deref(), Some("default"));
        for data in ["\n", "\nprod\tops\n", "missing\nprod\tops\n"] {
            assert!(context_choices(data, true).unwrap().is_empty());
        }
        assert_eq!(context_choices("\nprod\tops\n", false).unwrap().len(), 1);
    }

    #[test]
    fn forward_args_are_scoped_and_literal() {
        let mut f = sample();
        for kind in [Kind::Service, Kind::Pod] {
            f.kind = kind;
            let cmd = Kubectl::default().forward(&f);
            let args: Vec<_> = cmd
                .as_std()
                .get_args()
                .map(|a| a.to_str().unwrap())
                .collect();
            assert_eq!(
                args,
                [
                    "--context=dev cluster",
                    "--namespace=backend",
                    "port-forward",
                    "--address=127.0.0.1",
                    &format!("{}/api", kind.resource()),
                    "8080:80"
                ]
            );
        }
    }

    #[test]
    fn tcp_service_and_pod_choices() {
        let service = br#"{"spec":{"ports":[{"port":80,"targetPort":8080,"name":"http"},{"port":53,"protocol":"UDP"}]}}"#;
        assert_eq!(
            port_choices(Kind::Service, service).unwrap(),
            [Choice {
                value: "80".into(),
                label: "80 (http)".into(),
                context_namespace: None,
            }]
        );
        let pod = br#"{"spec":{"containers":[{},{"ports":[{"containerPort":5000},{"containerPort":9000}]},{"ports":[{"containerPort":5000}]}]}}"#;
        assert_eq!(port_choices(Kind::Pod, pod).unwrap().len(), 2);
        assert!(
            port_choices(Kind::Pod, br#"{"spec":{"containers":[{}]}}"#)
                .unwrap()
                .is_empty()
        );
    }
}
