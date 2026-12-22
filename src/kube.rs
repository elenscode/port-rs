use std::{path::PathBuf, process::Stdio, time::Duration};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use tokio::{process::Command, time::timeout};

use crate::config::{Forward, Kind, validate_resource};

#[derive(Clone)]
pub struct Kubectl(pub PathBuf);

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
    Contexts,
    Namespaces,
    Targets(Kind),
    Ports(Kind, String),
}

#[derive(Debug, PartialEq)]
pub struct Choice {
    pub value: String,
    pub label: String,
}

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

    pub async fn discover(
        &self,
        query: Query,
        context: &str,
        namespace: &str,
    ) -> Result<Vec<Choice>> {
        let mut cmd = self.command();
        if matches!(query, Query::Contexts) {
            cmd.args(["config", "get-contexts", "-o", "name"]);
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
                Query::Contexts => unreachable!(),
            }
        }
        let output = timeout(Duration::from_secs(15), cmd.output())
            .await
            .context("kubectl lookup timed out")?
            .context("Cannot run kubectl")?;
        ensure!(
            output.status.success(),
            "{}",
            clean(&String::from_utf8_lossy(&output.stderr))
        );
        if let Query::Ports(kind, _) = query {
            return port_choices(kind, &output.stdout);
        }
        let mut values: Vec<_> = String::from_utf8(output.stdout)?
            .lines()
            .filter(|s| !s.is_empty())
            .map(|line| {
                // Context names can themselves contain slashes (for example, EKS ARNs).
                let name = if matches!(query, Query::Contexts) {
                    line
                } else {
                    line.rsplit('/').next().unwrap()
                };
                Choice {
                    value: name.to_owned(),
                    label: name.to_owned(),
                }
            })
            .collect();
        values.sort_by(|a, b| a.value.cmp(&b.value));
        Ok(values)
    }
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
            Choice { value, label }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::sample;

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
                label: "80 (http)".into()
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
