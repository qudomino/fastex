use fastex_core::engine::{Engine, Interaction};
use fastex_core::input::FileSystem;
use std::path::Path;
use std::rc::Rc;

const PRELUDE: &str = "\\catcode`\\{=1 \\catcode`\\}=2 \\catcode`\\#=6\n";
const EXPANSION_DEPTH: &str = "! TeX capacity exceeded, sorry [expansion depth=10000].";
const INPUT_STACK: &str = "! TeX capacity exceeded, sorry [input stack size=10000].";
const HOST_STACK: usize = 1 << 20;

const RECURSIONS: [(&str, &str, &str); 9] = [
    ("romannumeral", "\\def\\a{\\romannumeral\\a}\\a", EXPANSION_DEPTH),
    ("number", "\\def\\a{\\number\\a}\\a", EXPANSION_DEPTH),
    ("expandafter", "\\def\\a{\\expandafter\\a\\a}\\a", INPUT_STACK),
    ("ifnum", "\\def\\a{\\ifnum\\a}\\a", EXPANSION_DEPTH),
    ("unless", "\\def\\a{\\unless\\ifdim\\a}\\a", EXPANSION_DEPTH),
    ("csname", "\\def\\a{\\csname\\a}\\a", EXPANSION_DEPTH),
    ("numexpr", "\\def\\a{\\numexpr\\a}\\count1=\\a", EXPANSION_DEPTH),
    ("glueexpr", "\\def\\a{\\glueexpr\\a}\\skip1=\\a", EXPANSION_DEPTH),
    ("pdfstrcmp", "\\def\\a{\\pdfstrcmp{\\a}{}}\\a", EXPANSION_DEPTH),
];

fn terminal_after(name: &str, body: &str) -> String {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("expansion-depth");
    std::fs::create_dir_all(&dir).unwrap();
    let mut fs = FileSystem::new(&dir);
    fs.overlay.insert(format!("{name}.tex"), Rc::from(format!("{PRELUDE}{body}\n\\end\n").as_bytes()));
    let mut e = Engine::new(fs);
    e.interaction = Interaction::Nonstop;
    let _ = e.run(&format!("{name}.tex"));
    String::from_utf8_lossy(&e.out.term).into_owned()
}

#[test]
fn every_kind_of_runaway_expansion_stops_at_tex_capacity_on_a_small_host_stack() {
    for (name, body, overflow) in RECURSIONS {
        let term = std::thread::Builder::new()
            .name(format!("expansion depth via {name}"))
            .stack_size(HOST_STACK)
            .spawn(move || terminal_after(name, body))
            .unwrap()
            .join()
            .unwrap_or_else(|_| panic!("the {name} recursion panicked"));
        assert!(term.contains(overflow), "the {name} recursion does not report `{overflow}`:\n{term}");
    }
}
