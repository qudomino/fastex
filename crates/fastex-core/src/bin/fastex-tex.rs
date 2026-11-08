use fastex_core::engine::{Engine, Interaction};
use fastex_core::input::FileSystem;
use std::io::Write;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut interaction = Interaction::ErrorStop;
    let mut first_line = None;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "-ini" | "-etex" => {}
            "-interaction=batchmode" => interaction = Interaction::Batch,
            "-interaction=nonstopmode" => interaction = Interaction::Nonstop,
            "-interaction=scrollmode" => interaction = Interaction::Scroll,
            "-interaction=errorstopmode" => interaction = Interaction::ErrorStop,
            a if a.starts_with('-') => {
                eprintln!("fastex-tex: unknown option {a}");
                return ExitCode::from(2);
            }
            a => first_line = Some(a.to_string()),
        }
    }
    let Some(first_line) = first_line else {
        eprintln!("usage: fastex-tex [-ini] [-interaction=MODE] FILE-OR-FIRST-LINE");
        return ExitCode::from(2);
    };
    let cwd = std::env::current_dir().expect("the current directory is readable");
    let mut engine = Engine::new(FileSystem::new(&cwd));
    engine.interaction = interaction;
    let result = engine.run(&first_line);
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
