// Standalone test executable. Real processes and listeners exercise shutdown on both OSes.
use std::{
    env,
    io::{Read, Write},
    net::TcpListener,
    process::exit,
};

fn main() {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.starts_with(&["config".into(), "view".into(), "-o".into()]) {
        assert_eq!(args.len(), 4);
        assert_eq!(
            args[3],
            r#"jsonpath={.current-context}{"\n"}{range .contexts[*]}{.name}{"\t"}{.context.namespace}{"\n"}{end}"#
        );
        println!("staging\nteam/dev\tfrontend\nstaging\tops");
        return;
    }
    if args.get(3).is_some_and(|s| s == "auth") {
        assert_eq!(args[2], "--request-timeout=5s");
        assert_eq!(args[4], "can-i");
        let check = match args[5..].join(" ").as_str() {
            "list services" => 0,
            "list pods" => 1,
            "create pods --subresource=portforward" => 2,
            _ => panic!("unexpected permission check"),
        };
        let answers = match (args[0].as_str(), args[1].as_str()) {
            ("--context=staging", "--namespace=ops") => ["yes", "no", "error"],
            ("--context=staging", "--namespace=qa") => ["no", "yes", "yes"],
            ("--context=team/dev", "--namespace=qa") => ["yes", "yes", "no"],
            ("--context=team/dev", "--namespace=backend") => ["yes", "no", "yes"],
            ("--context=limited", "--namespace=private") => ["yes", "error", "no"],
            _ => panic!("unexpected scope"),
        };
        match answers[check] {
            "yes" => println!("yes"),
            "no" => {
                println!("no - denied by policy");
                exit(1);
            }
            _ => {
                eprintln!("Error from server (Forbidden): cannot create selfsubjectaccessreviews");
                exit(1);
            }
        }
        return;
    }
    if args.iter().any(|s| s == "get") {
        assert_eq!(args[1], "--request-timeout=10s");
        if args[2] == "get" {
            assert_eq!(args[3], "namespaces");
            match args[0].as_str() {
                "--context=team/dev" => println!("namespace/backend\nnamespace/frontend"),
                "--context=staging" => println!("namespace/ops\nnamespace/qa"),
                "--context=limited" => {
                    eprintln!(
                        "Error from server (Forbidden): namespaces is forbidden: User \"test-user\" cannot list resource \"namespaces\" at the cluster scope"
                    );
                    exit(1);
                }
                _ => panic!("unexpected context"),
            }
            return;
        }
        assert_eq!(args[3], "get");
        if args[0] == "--context=limited" {
            assert_eq!(args[2], "--namespace=private");
            assert_eq!(args[4], "service");
            if args[5] == "-o" {
                println!("service/api\nservice/expired");
            } else {
                match args[5].as_str() {
                    "api" => eprintln!(
                        "Error from server (Forbidden): services \"api\" is forbidden: User \"test-user\" cannot get resource \"services\""
                    ),
                    "expired" => {
                        eprintln!("error: You must be logged in to the server (Unauthorized)")
                    }
                    _ => panic!("unexpected service"),
                }
                exit(1);
            }
            return;
        }
        if args[0] == "--context=staging" {
            assert_eq!(args[2], "--namespace=qa");
            let output = match (args[4].as_str(), args[5].as_str()) {
                ("service", "-o") => "service/worker\nservice/api",
                ("pod", "-o") => "pod/worker-0\npod/no-ports",
                ("pod", "worker-0") => {
                    r#"{"spec":{"containers":[{"ports":[{"containerPort":8080,"name":"http"},{"containerPort":53,"protocol":"UDP"}]},{"ports":[{"containerPort":9090,"name":"metrics"},{"containerPort":8080}]}]}}"#
                }
                ("pod", "no-ports") => r#"{"spec":{"containers":[{}]}}"#,
                _ => panic!("unexpected query"),
            };
            println!("{output}");
            return;
        }
        assert_eq!(args[0], "--context=team/dev");
        assert_eq!(args[2], "--namespace=backend");
        match args[4].as_str() {
            "service" if args[5] == "api" => {
                println!(
                    r#"{{"spec":{{"ports":[{{"port":80,"name":"http","targetPort":8080}},{{"port":443,"name":"https","targetPort":8443}}]}}}}"#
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
    if args[4] == "service/offline" {
        eprintln!("Unable to connect to the server: connection reset by peer");
        exit(1);
    }
    if args[4] == "service/denied" {
        eprintln!(
            "Error from server (Forbidden): pods \"api\" is forbidden: User \"test-user\" cannot create resource \"pods/portforward\""
        );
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
