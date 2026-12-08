#![forbid(unsafe_code)]
//! SigmaOS-systemd-generator — generator framework CLI.
//!
//! Commands:
//!   list                 discovered generator executables
//!   parse <file|->       parse generator stdout into dep edges
//!   run [phase]          run normal generators, show dep counts
//!   output [dir]         scan /run/systemd/generator* output tree
//!   cycle                ordering-cycle check on generated edges
//!
//! Env: SIGMAOS_GENERATOR_DIRS.

use std::path::Path;
use std::process::ExitCode;

use systemd_generator::{
    discover_generators, find_cycle, ordering_edges, parse_generator_output, run_all_normal,
    scan_generated_output,
};

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("sigmaos-systemd-generator: {msg}");
    ExitCode::from(1)
}

fn usage() -> ExitCode {
    eprintln!("usage: sigmaos-systemd-generator <list|parse|run|output|cycle> ...");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        return usage();
    };
    match cmd.as_str() {
        "list" => {
            let gens = discover_generators();
            if gens.is_empty() {
                println!("no generators found");
            }
            for g in gens {
                println!("{:<8} {}", g.phase, g.path.display());
            }
            ExitCode::SUCCESS
        }
        "parse" => {
            let Some(src) = args.get(1) else {
                return usage();
            };
            let text = if src == "-" {
                let mut s = String::new();
                use std::io::Read;
                if std::io::stdin().read_to_string(&mut s).is_err() {
                    return fail("stdin read failed");
                }
                s
            } else {
                match std::fs::read_to_string(src) {
                    Ok(t) => t,
                    Err(e) => return fail(e),
                }
            };
            let deps = parse_generator_output(&text);
            for d in &deps {
                println!("{} {} {}", d.unit, d.kind.suffix(), d.dep);
            }
            eprintln!("{} dep edges", deps.len());
            ExitCode::SUCCESS
        }
        "run" => match run_all_normal(&[]) {
            Ok(results) => {
                let mut total = 0;
                for (gen, deps) in &results {
                    println!("{}: {} dep edges", gen.path.display(), deps.len());
                    total += deps.len();
                }
                eprintln!("total: {total} edges from {} generators", results.len());
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        },
        "output" => {
            let dirs: Vec<String> = if args.len() > 1 {
                args[1..].to_vec()
            } else {
                vec![
                    "/run/systemd/generator".into(),
                    "/run/systemd/generator.early".into(),
                    "/run/systemd/generator.late".into(),
                ]
            };
            for d in dirs {
                let entries = scan_generated_output(Path::new(&d));
                println!("== {d}: {} entries", entries.len());
                for e in entries.iter().take(20) {
                    println!(
                        "  {:<28} {:<12} {} -> {:?}",
                        e.unit, e.kind, e.link_name, e.target
                    );
                }
                if entries.len() > 20 {
                    println!("  ... {} more", entries.len() - 20);
                }
            }
            ExitCode::SUCCESS
        }
        "cycle" => {
            // Build graph from parsed generator output on stdin.
            let mut s = String::new();
            use std::io::Read;
            if std::io::stdin().read_to_string(&mut s).is_err() {
                return fail("stdin read failed");
            }
            let deps = parse_generator_output(&s);
            let g = ordering_edges(&deps);
            match find_cycle(&g) {
                Some(c) => {
                    println!("ordering cycle detected:");
                    for u in &c {
                        println!("  {u}");
                    }
                    ExitCode::from(1)
                }
                None => {
                    println!("no ordering cycle ({} units)", g.len());
                    ExitCode::SUCCESS
                }
            }
        }
        _ => usage(),
    }
}
