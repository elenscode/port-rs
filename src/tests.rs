use std::{
    io::Read,
    net::{TcpListener, TcpStream},
    path::Path,
    process::Command,
    time::Duration,
};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Terminal, backend::TestBackend};
use tokio::time::timeout;
use uuid::Uuid;

use crate::{
    app::{App, Dialog},
    config::{Config, Kind, Profile, sample},
    editor::{Editor, Field},
    forward::{Manager, Status},
    kube::{Kubectl, Permission, Permissions},
    ui,
};

fn key(app: &mut App, code: KeyCode) {
    assert!(!app.event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE))));
}

fn type_keys(app: &mut App, text: &str) {
    for ch in text.chars() {
        key(
            app,
            match ch {
                '\t' => KeyCode::Tab,
                '\n' => KeyCode::Enter,
                '\x1b' => KeyCode::Esc,
                _ => KeyCode::Char(ch),
            },
        );
    }
}

fn render(app: &mut App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| ui::draw(frame, app)).unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .chunks(width.into())
        .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn keyboard_crud_and_layouts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut app = App::open(path.clone(), Kubectl(dir.path().join("missing"))).unwrap();
    assert!(render(&mut app, 88, 24).contains("No forwards yet"));
    type_keys(&mut app, "\ta개발\n\ta");
    assert!(render(&mut app, 40, 13).contains("Enter Save"));
    type_keys(
        &mut app,
        "database\tctx\tbackend\t \tpostgres-0\t5432\t15432\n",
    );
    let f = app.selected().unwrap();
    assert_eq!(f.kind, Kind::Pod);
    let id = f.id;
    for (w, h) in [(40, 13), (80, 24), (110, 32)] {
        let screen = render(&mut app, w, h);
        assert!(screen.contains("15432:5432"), "{screen}");
        assert!(screen.contains("Stopped"));
    }
    assert!(render(&mut app, 30, 10).contains("Resize"));
    type_keys(&mut app, "aother\tctx\tbackend\t\tpg\t80\t15432\n");
    assert!(render(&mut app, 100, 22).contains("already exists"));
    assert_eq!(app.profile().forwards.len(), 1);
    type_keys(&mut app, "\x1be-1\n");
    let saved = Config::load(&path).unwrap();
    assert_eq!(saved.profiles[1].name, "개발");
    assert_eq!(saved.profiles[1].forwards[0].id, id);
    assert_eq!(saved.profiles[1].forwards[0].name, "database-1");
    type_keys(&mut app, "dn");
    assert_eq!(app.profile().forwards.len(), 1);
    type_keys(&mut app, "dy\tdy");
    assert_eq!(app.profile().name, "Default");
    assert_eq!(Config::load(&path).unwrap().profiles.len(), 1);
    type_keys(&mut app, "d");
    assert!(app.message.contains("at least one"));
    type_keys(&mut app, "?");
    assert!(render(&mut app, 80, 24).contains("Keyboard"));
    type_keys(&mut app, "\x1b");
    assert!(app.event(Event::Key(KeyCode::Char('q').into())));
}

#[test]
fn failed_write_keeps_editor_and_config() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::open(dir.path().join("config.toml"), Kubectl::default()).unwrap();
    let before = app.config.clone();
    app.path = dir.path().to_owned();
    type_keys(&mut app, "\taTest\n");
    assert_eq!(app.config, before);
    assert!(matches!(app.dialog, Dialog::Edit(ref editor) if !editor.error.is_empty()));
}

async fn choose(app: &mut App, search: &str) {
    key(app, KeyCode::F(2));
    select_item(app, search).await;
    assert!(editor(app).picker.is_none());
}

async fn select_item(app: &mut App, search: &str) {
    type_keys(app, search);
    finish_lookup(app).await;
    key(app, KeyCode::Enter);
}

async fn finish_lookup(app: &mut App) {
    timeout(Duration::from_secs(5), async {
        while editor(app).loading() {
            app.next().await;
        }
    })
    .await
    .unwrap();
}

fn editor(app: &App) -> &Editor {
    let Dialog::Edit(editor) = &app.dialog else {
        panic!("expected editor");
    };
    editor
}

async fn checked_permissions(app: &mut App) -> Permissions {
    timeout(Duration::from_secs(5), async {
        loop {
            if let Some(permissions) = editor(app).permissions() {
                return permissions;
            }
            app.next().await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn namespace_permission_preview_follows_selection_and_context() {
    use Permission::{Allowed, Denied, Unknown};
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::open(dir.path().join("config.toml"), compile_fixture(dir.path())).unwrap();
    type_keys(&mut app, "aAPI");
    finish_lookup(&mut app).await;
    assert!(editor(&app).permission_namespace().is_none());
    type_keys(&mut app, "\t\t");
    key(&mut app, KeyCode::F(2));
    finish_lookup(&mut app).await;
    assert_eq!(editor(&app).permission_namespace(), Some("ops"));
    assert!(render(&mut app, 80, 24).contains("Checking permissions"));
    let ops = checked_permissions(&mut app).await;
    assert_eq!(
        ops,
        Permissions {
            services: Allowed,
            pods: Denied,
            port_forward: Unknown
        }
    );
    let screen = render(&mut app, 80, 24);
    assert!(
        screen.contains("Services Allowed  Pods Denied  Forward Unknown"),
        "{screen}"
    );
    key(&mut app, KeyCode::Down);
    assert_eq!(editor(&app).permission_namespace(), Some("qa"));
    assert!(editor(&app).permissions().is_none());
    let qa = checked_permissions(&mut app).await;
    assert_eq!(
        qa,
        Permissions {
            services: Denied,
            pods: Allowed,
            port_forward: Allowed
        }
    );
    assert_eq!(editor(&app).value(Field::Namespace), "ops");
    key(&mut app, KeyCode::Esc);
    assert_eq!(editor(&app).permissions(), Some(ops));
    choose(&mut app, "qa").await;
    assert_eq!(editor(&app).permissions(), Some(qa));
    let screen = render(&mut app, 40, 13);
    assert!(screen.contains("Svc No  Pod Yes  Fwd Yes"), "{screen}");
    key(&mut app, KeyCode::F(5));
    assert!(editor(&app).permissions().is_none());
    assert_eq!(checked_permissions(&mut app).await, qa);
    key(&mut app, KeyCode::BackTab);
    choose(&mut app, "dev").await;
    type_keys(&mut app, "\t");
    app.event(Event::Key(KeyEvent::new(
        KeyCode::Char('u'),
        KeyModifiers::CONTROL,
    )));
    app.event(Event::Paste("qa".into()));
    assert!(editor(&app).permission_namespace().is_none());
    key(&mut app, KeyCode::Tab);
    assert!(editor(&app).permissions().is_none());
    assert_eq!(
        checked_permissions(&mut app).await,
        Permissions {
            services: Allowed,
            pods: Allowed,
            port_forward: Denied,
        }
    );
    assert!(app.manager.access_log.is_empty());
    type_keys(&mut app, "\tapi\t80\t8080\n");
    assert_eq!(app.selected().unwrap().namespace, "qa");
}

#[tokio::test]
async fn kubectl_defaults_and_scoped_selection() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut app = App::open(path.clone(), compile_fixture(dir.path())).unwrap();
    type_keys(&mut app, "aAPI\t");
    finish_lookup(&mut app).await;
    assert_eq!(editor(&app).value(Field::Context), "staging");
    assert_eq!(editor(&app).value(Field::Namespace), "ops");
    key(&mut app, KeyCode::F(2));
    finish_lookup(&mut app).await;
    let screen = render(&mut app, 80, 24);
    assert!(screen.contains("* staging  (ops)"), "{screen}");
    type_keys(&mut app, "\x1b\t");
    choose(&mut app, "qa").await;
    assert_eq!(editor(&app).value(Field::Namespace), "qa");
    key(&mut app, KeyCode::BackTab);
    choose(&mut app, "team/dev").await;
    assert_eq!(editor(&app).value(Field::Namespace), "frontend");
    type_keys(&mut app, "\t");
    choose(&mut app, "back").await;
    type_keys(&mut app, "\t\tapi\t80\t8080\n");
    let saved = Config::load(&path).unwrap();
    let forward = &saved.profiles[0].forwards[0];
    assert_eq!(forward.context, "team/dev");
    assert_eq!(forward.namespace, "backend");
    type_keys(&mut app, "e\t");
    assert!(!editor(&app).loading());
    choose(&mut app, "").await;
    assert_eq!(editor(&app).value(Field::Context), "team/dev");
    assert_eq!(editor(&app).value(Field::Namespace), "backend");
    type_keys(&mut app, "\x1ba\t");
    app.event(Event::Paste("other".into()));
    assert!(!editor(&app).loading());
    assert_eq!(editor(&app).value(Field::Context), "other");
    assert_eq!(editor(&app).value(Field::Namespace), "");
    type_keys(&mut app, "\x1ba\t\t");
    choose(&mut app, "qa").await;
    assert_eq!(editor(&app).value(Field::Context), "staging");
    assert_eq!(editor(&app).value(Field::Namespace), "qa");
}

#[tokio::test]
async fn browse_pods_and_choose_declared_tcp_port() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut app = App::open(path.clone(), compile_fixture(dir.path())).unwrap();
    type_keys(&mut app, "aWorker\t\t");
    choose(&mut app, "qa").await;
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::F(2));
    finish_lookup(&mut app).await;
    let screen = render(&mut app, 80, 24);
    assert!(screen.contains("Find Services") && screen.contains("worker"));
    assert!(screen.contains("staging · qa"), "{screen}");
    key(&mut app, KeyCode::Tab);
    finish_lookup(&mut app).await;
    let screen = render(&mut app, 40, 13);
    assert!(
        screen.contains("Find Pods") && screen.contains("worker-0"),
        "{screen}"
    );
    select_item(&mut app, "worker").await;
    finish_lookup(&mut app).await;
    let screen = render(&mut app, 80, 24);
    assert!(screen.contains("TCP ports · pod/worker-0"), "{screen}");
    assert_eq!(screen.matches("8080").count(), 1);
    assert!(screen.contains("9090 (metrics)") && !screen.contains("53"));
    select_item(&mut app, "metrics").await;
    type_keys(&mut app, "\t19090\n");
    let saved = Config::load(&path).unwrap();
    let f = &saved.profiles[0].forwards[0];
    assert_eq!(f.kind, Kind::Pod);
    assert_eq!(f.target, "worker-0");
    assert_eq!(f.remote_port, 9090);

    // Switching lists and cancelling must not change the saved selection.
    type_keys(&mut app, "e\t\t\t\t");
    key(&mut app, KeyCode::F(2));
    type_keys(&mut app, "\t\x1b");
    assert!(!editor(&app).loading());
    assert_eq!(editor(&app).kind, Kind::Pod);
    assert_eq!(editor(&app).value(Field::Remote), "9090");
    key(&mut app, KeyCode::F(2));
    select_item(&mut app, "no-ports").await;
    assert_eq!(editor(&app).value(Field::Remote), "");
    finish_lookup(&mut app).await;
    assert!(render(&mut app, 40, 13).contains("No TCP ports declared"));
    type_keys(&mut app, "\x1b7654");
    assert_eq!(editor(&app).value(Field::Remote), "7654");
    for _ in 0..3 {
        key(&mut app, KeyCode::BackTab);
    }
    choose(&mut app, "ops").await;
    assert_eq!(editor(&app).value(Field::Target), "");
    assert_eq!(editor(&app).value(Field::Remote), "");
    assert_eq!(editor(&app).value(Field::Local), "19090");
}

#[tokio::test]
async fn access_log_survives_picker_and_unsaved_forward() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::open(dir.path().join("config.toml"), compile_fixture(dir.path())).unwrap();
    type_keys(&mut app, "aTest\tlimited\t");
    key(&mut app, KeyCode::F(2));
    finish_lookup(&mut app).await;
    let screen = render(&mut app, 80, 24);
    assert!(
        screen.contains("[WARN] Forbidden") && screen.contains("list namespaces"),
        "{screen}"
    );
    assert!(screen.contains("limited (cluster)") && !screen.contains("test-user"));

    // Listing namespaces can be forbidden even when listing a namespace's services works.
    type_keys(&mut app, "\x1bprivate\t\t");
    key(&mut app, KeyCode::F(2));
    select_item(&mut app, "api").await;
    finish_lookup(&mut app).await;
    let screen = render(&mut app, 80, 24);
    assert!(screen.contains("get service/api") && screen.contains("limited / private"));
    assert!(screen.contains("Esc to enter manually"));
    type_keys(&mut app, "\x1b");
    key(&mut app, KeyCode::BackTab);
    key(&mut app, KeyCode::F(2));
    select_item(&mut app, "expired").await;
    finish_lookup(&mut app).await;
    let screen = render(&mut app, 80, 24);
    assert!(screen.contains("[ERROR] Unauthorized") && screen.contains("sign in again"));
    type_keys(&mut app, "\x1b\x1b");
    assert!(app.selected().is_none());
    assert!(render(&mut app, 40, 13).contains("w Access 3"));
    key(&mut app, KeyCode::Char('w'));
    let screen = render(&mut app, 90, 24);
    assert!(screen.contains("Access log") && screen.contains("list namespaces"));
    assert!(screen.contains("get service/api") && screen.contains("get service/expired"));
    assert!(!screen.contains("test-user"));
    assert_eq!(app.manager.access_log.len(), 3);
    key(&mut app, KeyCode::Esc);
    assert!(matches!(app.dialog, Dialog::Main));
    let reopened = App::open(app.path.clone(), Kubectl::default()).unwrap();
    assert!(reopened.manager.access_log.is_empty());
}

#[tokio::test]
async fn manual_entry_without_kubectl() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::open(
        dir.path().join("config.toml"),
        Kubectl(dir.path().join("missing")),
    )
    .unwrap();
    type_keys(&mut app, "a");
    finish_lookup(&mut app).await;
    assert!(editor(&app).error.contains("Cannot run kubectl"));
    assert!(app.manager.access_log.is_empty());
    type_keys(&mut app, "api\tmanual\tbackend\t");
    assert_eq!(checked_permissions(&mut app).await, Permissions::default());
    assert!(render(&mut app, 80, 24).contains("Services Unknown  Pods Unknown  Forward Unknown"));
    type_keys(&mut app, "\tapi\t80\t8080\n");
    assert_eq!(app.selected().unwrap().context, "manual");
}

async fn until(manager: &mut Manager, id: Uuid, expected: Status) {
    let result = timeout(Duration::from_secs(12), async {
        while manager.status(id) != expected {
            manager.next().await;
        }
    })
    .await;
    assert!(
        result.is_ok(),
        "Expected {expected:?}, got {:?}: {:?}",
        manager.status(id),
        manager.session(id).unwrap().logs
    );
}

fn free_ports() -> [u16; 4] {
    let listeners: [_; 4] = std::array::from_fn(|_| TcpListener::bind(("127.0.0.1", 0)).unwrap());
    listeners.map(|socket| socket.local_addr().unwrap().port())
}

fn compile_fixture(dir: &Path) -> Kubectl {
    let path = dir.join(format!("kubectl{}", std::env::consts::EXE_SUFFIX));
    assert!(
        Command::new("rustc")
            .args(["--edition=2024", "tests/fixtures/kubectl.rs", "-o"])
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    Kubectl(path)
}

#[tokio::test]
async fn retry_limit_is_saved_per_forward_and_applied_after_disconnect() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let kube = compile_fixture(dir.path());
    let mut app = App::open(path.clone(), kube.clone()).unwrap();
    let [local, other, ..] = free_ports();
    type_keys(
        &mut app,
        &format!("aTest\tdev\tqa\t\tunstable\t80\t{local}\t"),
    );
    assert_eq!(editor(&app).field, Field::MaxRetries);
    assert_eq!(editor(&app).value(Field::MaxRetries), "3");
    let screen = render(&mut app, 40, 13);
    assert!(
        screen.contains("Max retries") && screen.contains("0 = no retry"),
        "{screen}"
    );
    key(&mut app, KeyCode::Backspace);
    type_keys(&mut app, "256\n");
    assert!(render(&mut app, 40, 13).contains("Max retries must be 0-255"));
    app.event(Event::Key(KeyEvent::new(
        KeyCode::Char('u'),
        KeyModifiers::CONTROL,
    )));
    type_keys(&mut app, "1\n");
    type_keys(
        &mut app,
        &format!("aOffline\tdev\tqa\t\toffline\t80\t{other}\n"),
    );

    let mut app = App::open(path.clone(), kube).unwrap();
    let id = app.selected().unwrap().id;
    assert_eq!(app.selected().unwrap().max_retries, 1);
    let offline = &app.profile().forwards[1];
    assert_eq!(offline.max_retries, 3);
    let offline_id = offline.id;
    type_keys(&mut app, "s");
    until(&mut app.manager, id, Status::Retrying(1)).await;
    assert!(render(&mut app, 40, 13).contains("Retry 1/1"));
    until(&mut app.manager, id, Status::Failed).await;
    until(&mut app.manager, offline_id, Status::Failed).await;
    let logs = &app.manager.session(id).unwrap().logs;
    assert!(logs.iter().any(|s| s.contains("retry 1/1 in 1s")));
    assert_eq!(
        logs.iter()
            .filter(|s| s.contains("Forwarding from"))
            .count(),
        2
    );
    assert!(
        !app.manager
            .session(offline_id)
            .unwrap()
            .logs
            .iter()
            .any(|s| s.contains("retry"))
    );

    type_keys(&mut app, "e");
    key(&mut app, KeyCode::BackTab);
    assert_eq!(editor(&app).value(Field::MaxRetries), "1");
    key(&mut app, KeyCode::Backspace);
    type_keys(&mut app, "0\n");
    assert_eq!(
        Config::load(&path).unwrap().profiles[0].forwards[0].max_retries,
        0
    );
    type_keys(&mut app, " ");
    until(&mut app.manager, id, Status::Failed).await;
    let logs = &app.manager.session(id).unwrap().logs;
    assert_eq!(
        logs.iter()
            .filter(|s| s.contains("Forwarding from"))
            .count(),
        1
    );
    assert!(!logs.iter().any(|s| s.contains("retry")));
}

#[tokio::test]
async fn discovery_profile_lifecycle_and_retries() {
    let dir = tempfile::tempdir().unwrap();
    let kube = compile_fixture(dir.path());
    let path = dir.path().join("config.toml");
    let mut app = App::open(path.clone(), kube.clone()).unwrap();
    type_keys(&mut app, "aAPI\t");
    choose(&mut app, "dev").await;
    type_keys(&mut app, "\t");
    choose(&mut app, "back").await;
    type_keys(&mut app, "\t \t");
    key(&mut app, KeyCode::F(2));
    finish_lookup(&mut app).await;
    let screen = render(&mut app, 80, 24);
    assert!(screen.contains("[WARN] Forbidden") && screen.contains("list pods"));
    assert!(app.manager.access_log[0].contains("team/dev / backend"));
    type_keys(&mut app, "\t");
    select_item(&mut app, "api").await;
    assert_eq!(editor(&app).kind, Kind::Service);
    assert_eq!(editor(&app).field, Field::Remote);
    finish_lookup(&mut app).await;
    let screen = render(&mut app, 80, 24);
    assert!(screen.contains("TCP ports · service/api"), "{screen}");
    assert!(screen.contains("80 (http)") && screen.contains("443 (https)"));
    select_item(&mut app, "80").await;
    let [local, denied_port, pod_port, unstable_port] = free_ports();
    type_keys(&mut app, &format!("\t{local}\n"));
    let f = app.selected().unwrap().clone();
    assert_eq!(f.context, "team/dev");
    assert_eq!(f.remote_port, 80);

    let denied = crate::config::Forward {
        target: "denied".into(),
        local_port: denied_port,
        ..sample()
    };
    let pod = crate::config::Forward {
        kind: Kind::Pod,
        local_port: pod_port,
        ..sample()
    };
    let conflict = crate::config::Forward {
        local_port: local,
        ..sample()
    };
    app.config.profiles[0].forwards.push(denied.clone());
    let mut other = Profile::new("other".into());
    other.forwards = vec![pod.clone(), conflict.clone()];
    app.config.profiles.push(other);
    app.config.save(&path).unwrap();
    let mut app = App::open(path, kube).unwrap();
    assert_eq!(app.manager.status(f.id), Status::Stopped);
    type_keys(&mut app, "ss");
    until(&mut app.manager, f.id, Status::Running).await;
    until(&mut app.manager, denied.id, Status::Failed).await;
    assert_eq!(app.manager.access_log.len(), 1);
    let issue = &app.manager.access_log[0];
    assert!(issue.contains("[ERROR] Forbidden") && issue.contains("port-forward service/denied"));
    assert!(issue.contains("dev cluster / backend") && issue.contains("pods/portforward"));
    assert!(!issue.contains("test-user"));
    assert_eq!(
        app.manager
            .session(denied.id)
            .unwrap()
            .logs
            .iter()
            .filter(|s| s.contains("Forbidden"))
            .count(),
        1
    );
    type_keys(&mut app, "e");
    assert!(app.message.contains("Stop"));
    type_keys(&mut app, "\tjs");
    until(&mut app.manager, pod.id, Status::Running).await;
    assert_eq!(app.manager.status(conflict.id), Status::Failed);
    assert_eq!(app.manager.status(f.id), Status::Running);
    const EXPECTED: &[u8] = b"service/api";
    let mut response = [0; EXPECTED.len()];
    let mut client = TcpStream::connect(("127.0.0.1", local)).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    client.read_exact(&mut response).unwrap();
    assert_eq!(response, EXPECTED);
    client.shutdown(std::net::Shutdown::Write).unwrap();
    drop(client);
    until(&mut app.manager, f.id, Status::Retrying(1)).await;
    until(&mut app.manager, f.id, Status::Running).await;
    type_keys(&mut app, "r");
    until(&mut app.manager, pod.id, Status::Running).await;
    type_keys(&mut app, "x");
    until(&mut app.manager, pod.id, Status::Stopped).await;
    assert_eq!(app.manager.status(f.id), Status::Running);

    let unstable = crate::config::Forward {
        target: "unstable".into(),
        local_port: unstable_port,
        ..sample()
    };
    app.manager.start(&unstable);
    until(&mut app.manager, unstable.id, Status::Retrying(1)).await;
    app.manager.stop(unstable.id);
    until(&mut app.manager, unstable.id, Status::Stopped).await;
    app.manager.start(&unstable);
    for i in 1..=3 {
        until(&mut app.manager, unstable.id, Status::Retrying(i)).await;
    }
    until(&mut app.manager, unstable.id, Status::Failed).await;
    assert!(app.event(Event::Key(KeyEvent::new(
        KeyCode::Char('c'),
        KeyModifiers::CONTROL
    ))));
    app.manager.shutdown().await;
    assert!(TcpListener::bind(("127.0.0.1", local)).is_ok());
    assert!(TcpListener::bind(("127.0.0.1", pod.local_port)).is_ok());
}
