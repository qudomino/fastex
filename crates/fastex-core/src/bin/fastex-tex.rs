use fastex_core::engine::{Engine, Interaction};
use fastex_core::input::FileSystem;
use fastex_core::print::MAX_ERROR_LINE;
use fastex_core::terminal::{Terminal, requested_format};
use std::io::{Read, Write};
use std::process::ExitCode;

const ENGINE_STACK: usize = 256 << 20;

fn main() -> ExitCode {
    std::thread::Builder::new()
        .name("fastex-engine".to_string())
        .stack_size(ENGINE_STACK)
        .spawn(run_tex)
        .expect("the engine thread starts")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

fn run_tex() -> ExitCode {
    let mut interaction = Interaction::ErrorStop;
    let mut words: Vec<String> = Vec::new();
    let mut journaling = true;
    let mut spans = true;
    let mut translate_file = None;
    let (mut ini, mut etex) = (false, false);
    for arg in std::env::args().skip(1) {
        let option = if arg.starts_with("--") { &arg[1..] } else { arg.as_str() };
        match option {
            "-ini" => ini = true,
            "-etex" => etex = true,
            "-no-journal" => journaling = false,
            "-no-spans" => spans = false,
            "-interaction=batchmode" => interaction = Interaction::Batch,
            "-interaction=nonstopmode" => interaction = Interaction::Nonstop,
            "-interaction=scrollmode" => interaction = Interaction::Scroll,
            "-interaction=errorstopmode" => interaction = Interaction::ErrorStop,
            a if a.starts_with("-translate-file=") => translate_file = Some(a["-translate-file=".len()..].to_string()),
            a if a.starts_with('-') => {
                eprintln!("fastex-tex: unknown option {a}");
                return ExitCode::from(2);
            }
            _ => words.push(arg),
        }
    }
    let cwd = std::env::current_dir().expect("the current directory is readable");
    let mut engine = Engine::new(FileSystem::new(&cwd));
    engine.interaction = interaction;
    engine.st.journaling = journaling;
    engine.spans.enabled = spans;
    if ini && !etex {
        engine.enter_compatibility_mode();
    }
    for (var, field) in [
        ("error_line", &mut engine.out.error_line),
        ("half_error_line", &mut engine.out.half_error_line),
        ("max_print_line", &mut engine.out.max_print_line),
    ] {
        if let Some(v) = std::env::var(var).ok().and_then(|v| v.trim().parse::<usize>().ok()) {
            *field = v;
        }
    }
    engine.out.error_line = engine.out.error_line.clamp(45, MAX_ERROR_LINE - 1);
    engine.out.half_error_line = engine.out.half_error_line.clamp(30, engine.out.error_line - 15);
    engine.out.max_print_line = engine.out.max_print_line.max(60);
    let first_line = if words.is_empty() {
        let mut input = Vec::new();
        std::io::stdin().read_to_end(&mut input).ok();
        let line = Terminal::new(&input).first_line(&mut engine.out.term);
        match line {
            Some(line) => line,
            None => return ExitCode::from(1),
        }
    } else {
        words.join(" ")
    };
    if let Some(name) = requested_format(&first_line) {
        eprintln!("fastex-tex: formats live only in memory, so `&{name}' cannot be loaded");
        return ExitCode::from(2);
    }
    if let Some(name) = translate_file {
        if let Err(e) = engine.read_tcx_file(&name) {
            eprintln!("fastex-tex: {e}");
            return ExitCode::from(2);
        }
    }
    let result = engine.run(&first_line);
    if fastex_core::stats::enabled() {
        let counts: Vec<String> =
            fastex_core::stats::snapshot().iter().map(|(name, n)| format!("{name}={n}")).collect();
        eprintln!("fastex-stats {}", counts.join(" "));
    }
    std::io::stdout().write_all(&engine.out.term).ok();
    if let Some(log) = &engine.log_name {
        std::fs::write(cwd.join(log), &engine.out.log).ok();
    }
    for (name, data) in &engine.written {
        std::fs::write(cwd.join(name), data).ok();
    }
    match result {
        Ok(()) if engine.history < fastex_core::engine::History::ErrorMessageIssued => ExitCode::SUCCESS,
        _ => ExitCode::from(1),
    }
}
