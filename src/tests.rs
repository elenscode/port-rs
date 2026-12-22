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
    forward::{Manager, Status},
    kube::Kubectl,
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

#[test]
fn keyboard_crud_and_layouts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut app = App::open(path.clone(), Kubectl::default()).unwrap();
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
    type_keys(app, search);
    timeout(Duration::from_secs(5), app.dialog.lookup())
        .await
        .unwrap();
    key(app, KeyCode::Enter);
    assert!(matches!(app.dialog, Dialog::Edit(ref e) if e.picker.is_none()));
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
    app.dialog.lookup().await;
    assert!(render(&mut app, 80, 24).contains("Forbidden"));
    type_keys(&mut app, "\x1b");
    key(&mut app, KeyCode::BackTab);
    type_keys(&mut app, " \t");
    choose(&mut app, "api").await;
    type_keys(&mut app, "\t");
    choose(&mut app, "http").await;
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
