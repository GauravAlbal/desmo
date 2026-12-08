use desmo_trace::{check_coverage, parse_trace, CoverageSpec};
use std::process;

fn usage() -> &'static str {
    "usage: desmo-trace check --trace <file.jsonl|file.json> [--actions <a,b,...>] [--fields <f1,f2,...>] [--require-all-actions] [--require-all-fields] [--json]"
}

fn split_csv(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] != "check" {
        eprintln!("{}", usage());
        process::exit(2);
    }

    let mut trace_path: Option<String> = None;
    let mut actions: Vec<String> = Vec::new();
    let mut fields: Vec<String> = Vec::new();
    let mut require_all_actions = false;
    let mut require_all_fields = false;
    let mut json_out = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--trace" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("--trace requires a file path\n{}", usage());
                    process::exit(2);
                }
                trace_path = Some(args[i].clone());
            }
            "--actions" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("--actions requires a comma-separated list\n{}", usage());
                    process::exit(2);
                }
                actions.extend(split_csv(&args[i]));
            }
            "--fields" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("--fields requires a comma-separated list\n{}", usage());
                    process::exit(2);
                }
                fields.extend(split_csv(&args[i]));
            }
            "--require-all-actions" => require_all_actions = true,
            "--require-all-fields" => require_all_fields = true,
            "--json" => json_out = true,
            "--help" | "-h" => {
                println!("{}", usage());
                process::exit(0);
            }
            other => {
                eprintln!("unknown flag: {other}\n{}", usage());
                process::exit(2);
            }
        }
        i += 1;
    }

    let Some(path) = trace_path else {
        eprintln!("--trace is required\n{}", usage());
        process::exit(2);
    };

    let content = match std::fs::read_to_string(&path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error reading `{path}`: {e}");
            process::exit(2);
        }
    };

    let steps = match parse_trace(&content) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error parsing trace `{path}`: {e}");
            process::exit(2);
        }
    };

    let spec = CoverageSpec {
        required_actions: actions,
        required_fields: fields,
        require_all_actions,
        require_all_fields,
    };
    let report = check_coverage(&steps, &spec);

    if json_out {
        println!("{}", report.to_json_string());
    } else if report.ok {
        println!(
            "ok: {} steps checked ({} unique actions seen)",
            report.step_count,
            report.seen_actions.len()
        );
    } else {
        eprintln!(
            "coverage check failed ({} steps checked):",
            report.step_count
        );
        if !report.missing_actions.is_empty() {
            eprintln!("  missing actions: {}", report.missing_actions.join(", "));
        }
        for (idx, missing) in &report.missing_fields_by_step {
            eprintln!("  step {idx} missing fields: {}", missing.join(", "));
        }
    }

    if report.ok {
        process::exit(0);
    } else {
        process::exit(1);
    }
}
