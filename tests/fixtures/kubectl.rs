// Standalone test executable. Real processes and listeners exercise shutdown on both OSes.
use std::{
    env,
    io::{Read, Write},
    net::TcpListener,
    process::exit,
};

fn main() {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args == ["config", "get-contexts", "-o", "name"] {
        println!("staging\nteam/dev");
        return;
    }
    if args.iter().any(|s| s == "get") {
        assert_eq!(args[0], "--context=team/dev");
        assert_eq!(args[1], "--request-timeout=10s");
        if args[2] == "get" {
            assert_eq!(args[3], "namespaces");
            println!("namespace/backend\nnamespace/frontend");
            return;
        }
        assert_eq!(args[2], "--namespace=backend");
        match args[4].as_str() {
            "service" if args[5] == "api" => {
                println!(
                    r#"{{"spec":{{"ports":[{{"port":80,"name":"http","targetPort":8080}}]}}}}"#
                );
            }
            "service" => println!("service/auth\nservice/api"),
            _ => {
                eprintln!("Forbidden: cannot list pods");
                exit(1);
            }
        }
        return;
    }
    assert_eq!(args[2], "port-forward");
    assert_eq!(args[3], "--address=127.0.0.1");
    let (local, remote) = args[5].split_once(':').unwrap();
    if args[4] == "service/denied" {
        eprintln!("Forbidden: no access");
        exit(1);
    }
    let listener = TcpListener::bind(format!("127.0.0.1:{local}")).unwrap();
    println!("Forwarding from 127.0.0.1:{local} -> {remote}");
    if args[4] == "service/unstable" {
        eprintln!("Lost connection to pod");
        exit(1);
    }
    for client in listener.incoming() {
        let mut client = client.unwrap();
        client.write_all(args[4].as_bytes()).unwrap();
        // Wait for the client to receive the response before simulating a lost pod.
        client.read_to_end(&mut Vec::new()).unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();
        if args[4] == "service/api" {
            return;
        }
    }
}
