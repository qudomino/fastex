use fastex_kpse::{Format, Kpse};

fn main() {
    let mut progname = "kpsewhich".to_string();
    let mut format = None;
    let mut all = false;
    let mut names = Vec::new();
    let mut show_path = None;
    let mut var_value = None;
    for arg in std::env::args().skip(1) {
        let arg = arg.trim_start_matches('-').to_string();
        if let Some(p) = arg.strip_prefix("progname=") {
            progname = p.to_string();
        } else if let Some(f) = arg.strip_prefix("format=") {
            format = Some(parse_format(f));
        } else if let Some(f) = arg.strip_prefix("show-path=") {
            show_path = Some(parse_format(f));
        } else if let Some(v) = arg.strip_prefix("var-value=") {
            var_value = Some(v.to_string());
        } else if arg == "all" {
            all = true;
        } else {
            names.push(arg);
        }
    }
    let kpse = Kpse::new(&progname);
    for warning in kpse.warnings() {
        eprintln!("warning: {warning}");
    }
    if let Some(format) = show_path {
        println!("{}", kpse.search_path(format));
    }
    if let Some(var) = var_value {
        println!("{}", kpse.var_value(&var).unwrap_or_default());
    }
    let mut missing = false;
    for name in names {
        let format = format
            .or_else(|| Format::from_file_name(&name))
            .unwrap_or(Format::Tex);
        let found = if all {
            kpse.find_all(&name, format)
        } else {
            kpse.find(&name, format).into_iter().collect()
        };
        missing |= found.is_empty();
        for path in found {
            println!("{}", path.display());
        }
    }
    std::process::exit(i32::from(missing));
}

fn parse_format(name: &str) -> Format {
    Format::ALL
        .into_iter()
        .find(|f| f.kpsewhich_name() == name)
        .unwrap_or_else(|| panic!("unsupported format {name:?}; use one of tex, tfm, vf, \"type1 fonts\", \"enc files\", map"))
}
