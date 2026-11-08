use fastex_core::engine::{Engine, Interaction};
use fastex_core::input::FileSystem;
use std::io::Write;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut interaction = Interaction::ErrorStop;
    let mut words: Vec<String> = Vec::new();
    let mut journaling = true;
    let mut translate_file = None;
    for arg in std::env::args().skip(1) {
        let option = if arg.starts_with("--") { &arg[1..] } else { arg.as_str() };
        match option {
            "-ini" | "-etex" => {}
            "-no-journal" => journaling = false,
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
    if words.is_empty() {
        eprintln!(
            "usage: fastex-tex [-ini] [-no-journal] [-interaction=MODE] [-translate-file=TCX] FILE-OR-FIRST-LINE"
        );
        return ExitCode::from(2);
    }
    let first_line = words.join(" ");
    let cwd = std::env::current_dir().expect("the current directory is readable");
    let mut engine = Engine::new(FileSystem::new(&cwd));
    engine.interaction = interaction;
    engine.st.journaling = journaling;
    if let Some(name) = translate_file {
        if let Err(e) = engine.read_tcx_file(&name) {
            eprintln!("fastex-tex: {e}");
            return ExitCode::from(2);
        }
    }
    let result = engine.run(&first_line);
    if fastex_core::stats::enabled() {
        let counts: Vec<String> = fastex_core::stats::snapshot().iter().map(|(name, n)| format!("{name}={n}")).collect();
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
