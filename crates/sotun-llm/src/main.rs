//! `sotun-llm check <dir> [--sensitive a.b]...` | `serve <dir> [--addr 127.0.0.1:8090]` | `run <dir> <task> <input.json|-> [--lang en]`

use std::collections::BTreeSet;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;

use sotun_llm::{Config, Llm};

fn usage() -> ! {
    eprintln!(
        "usage: sotun-llm check <dir> [--sensitive entity.field]... | serve <dir> [--addr A] | run <dir> <task> <input.json|-> [--lang fa|en]"
    );
    std::process::exit(2)
}

fn flag(args: &[String], name: &str) -> Vec<String> {
    args.windows(2)
        .filter(|w| w[0] == name)
        .map(|w| w[1].clone())
        .collect()
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(cmd), Some(dir)) = (args.first(), args.get(1)) else {
        usage()
    };
    let dir = PathBuf::from(dir);
    match cmd.as_str() {
        "check" => {
            let sens: BTreeSet<String> = flag(&args, "--sensitive").into_iter().collect();
            match sotun_llm::check_dir(&dir, &sens) {
                Ok(errs) if errs.is_empty() => println!("llm check: ok"),
                Ok(errs) => {
                    errs.iter().for_each(|e| eprintln!("error: {e}"));
                    std::process::exit(1)
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    std::process::exit(1)
                }
            }
        }
        "serve" => {
            let addr = flag(&args, "--addr")
                .pop()
                .unwrap_or_else(|| "127.0.0.1:8090".into());
            let llm = Arc::new(Llm::load(&dir, Config::from_env()).unwrap_or_else(|e| {
                eprintln!("error: {e}");
                std::process::exit(1)
            }));
            let listener = tokio::net::TcpListener::bind(&addr)
                .await
                .unwrap_or_else(|e| {
                    eprintln!("error: bind {addr}: {e}");
                    std::process::exit(1)
                });
            println!(
                "listening {}",
                listener.local_addr().map(|a| a.to_string()).unwrap_or(addr)
            );
            let _ = axum::serve(listener, sotun_llm::http::router(llm)).await;
        }
        "run" => {
            let (Some(task), Some(src)) = (args.get(2), args.get(3)) else {
                usage()
            };
            let mut text = String::new();
            if src == "-" {
                let _ = std::io::stdin().read_to_string(&mut text);
            } else {
                text = std::fs::read_to_string(src).unwrap_or_default();
            }
            let input = serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
            let lang = flag(&args, "--lang").pop().unwrap_or_else(|| "fa".into());
            let llm = Llm::load(&dir, Config::from_env()).unwrap_or_else(|e| {
                eprintln!("error: {e}");
                std::process::exit(1)
            });
            match llm.run(task, input, &lang).await {
                Ok(o) => println!("{}", serde_json::to_string(&o).unwrap_or_default()),
                Err(e) => {
                    eprintln!("error: {e}");
                    std::process::exit(1)
                }
            }
        }
        _ => usage(),
    }
}
