use std::path::{Path, PathBuf};

use fastex_kpse::{Format, Kpse};

struct Tree {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

fn write(path: &Path, contents: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

fn ls_r(root: &Path, files: &[&str]) {
    let mut by_dir: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for file in files {
        let (dir, name) = file.rsplit_once('/').unwrap();
        by_dir.entry(format!("./{dir}")).or_default().push(name.to_string());
    }
    let mut text = String::from("% ls-R -- filename database for kpathsea; do not change this line.\n");
    for (dir, names) in by_dir {
        text.push_str(&format!("\n{dir}:\n"));
        for name in names {
            text.push_str(&name);
            text.push('\n');
        }
    }
    write(&root.join("ls-R"), &text);
}

const DIST_FILES: [&str; 5] = [
    "tex/latex/base/article.cls",
    "tex/latex/other/article.cls",
    "tex/generic/shared/shared.tex",
    "tex/plain/base/plain.tex",
    "fonts/tfm/public/cmr10.tfm",
];

fn tree() -> Tree {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let dist = root.join("dist");
    for file in DIST_FILES {
        write(&dist.join(file), "% dist\n");
    }
    write(&dist.join("tex/latex/unlisted/unlisted.sty"), "% not in ls-R\n");
    ls_r(&dist, &DIST_FILES);
    write(&root.join("user/tex/latex/mine/mine.sty"), "% user tree, no ls-R\n");
    write(&root.join("user/tex/latex/article.cls"), "% shadows dist\n");
    write(
        &root.join("web2c/texmf.cnf"),
        &format!(
            "% synthetic\nTEXMFROOT = {}\nTEXMF = {{$TEXMFROOT/user,!!$TEXMFROOT/dist}}\nTEXMFDBS = {{!!$TEXMFROOT/dist}}\n\
             TEXINPUTS.pdflatex = .;$TEXMF/tex/{{latex,generic}}//\nTEXINPUTS = .;$TEXMF/tex/{{plain,generic}}//\n\
             TFMFONTS = .;$TEXMF/fonts/tfm//\ntry_std_extension_first = t\n",
            root.display()
        ),
    );
    write(&root.join("doc-a/doc.tex"), "a");
    write(&root.join("doc-b/doc.tex"), "b");
    Tree { _dir: dir, root }
}

fn kpse(tree: &Tree, progname: &str) -> Kpse {
    Kpse::builder(progname)
        .env(Default::default())
        .env_var("TEXMFCNF", &tree.root.join("web2c").to_string_lossy())
        .env_var("HOME", &tree.root.to_string_lossy())
        .current_dir(tree.root.join("doc-a"))
        .build()
}

fn found(kpse: &Kpse, name: &str, format: Format) -> Option<String> {
    kpse.find(name, format).map(|p| p.to_string_lossy().into_owned())
}

#[test]
fn program_qualified_paths_and_precedence() {
    let tree = tree();
    let root = tree.root.display().to_string();
    let latex = kpse(&tree, "pdflatex");
    assert!(latex.warnings().is_empty(), "{:?}", latex.warnings());
    assert_eq!(found(&latex, "article.cls", Format::Tex), Some(format!("{root}/user/tex/latex/article.cls")));
    assert_eq!(found(&latex, "mine.sty", Format::Tex), Some(format!("{root}/user/tex/latex/mine/mine.sty")));
    assert_eq!(found(&latex, "plain", Format::Tex), None);
    assert_eq!(found(&latex, "shared", Format::Tex), Some(format!("{root}/dist/tex/generic/shared/shared.tex")));
    assert_eq!(
        latex.find_all("article.cls", Format::Tex),
        vec![
            PathBuf::from(format!("{root}/user/tex/latex/article.cls")),
            PathBuf::from(format!("{root}/dist/tex/latex/base/article.cls")),
            PathBuf::from(format!("{root}/dist/tex/latex/other/article.cls")),
        ]
    );
    let plain = kpse(&tree, "pdftex");
    assert_eq!(found(&plain, "plain", Format::Tex), Some(format!("{root}/dist/tex/plain/base/plain.tex")));
    assert_eq!(found(&plain, "article.cls", Format::Tex), None);
    assert_eq!(found(&plain, "cmr10", Format::Tfm), Some(format!("{root}/dist/fonts/tfm/public/cmr10.tfm")));
    assert_eq!(found(&plain, "doc", Format::Tex), Some("./doc.tex".to_string()));
}

#[test]
fn database_trees_are_not_searched_on_disk() {
    let tree = tree();
    let latex = kpse(&tree, "pdflatex");
    assert_eq!(found(&latex, "unlisted.sty", Format::Tex), None);
    assert_eq!(latex.find_must_exist("unlisted.sty", Format::Tex), None);
}

#[test]
fn refresh_picks_up_a_rebuilt_database() {
    let tree = tree();
    let latex = kpse(&tree, "pdflatex");
    let clone = latex.clone();
    assert!(!latex.refresh_if_changed());
    assert_eq!(found(&latex, "unlisted.sty", Format::Tex), None);
    let mut files = DIST_FILES.to_vec();
    files.push("tex/latex/unlisted/unlisted.sty");
    ls_r(&tree.root.join("dist"), &files);
    assert!(latex.refresh_if_changed());
    assert_eq!(
        found(&clone, "unlisted.sty", Format::Tex),
        Some(format!("{}/dist/tex/latex/unlisted/unlisted.sty", tree.root.display()))
    );
}

#[test]
fn deleted_tree_files_vanish_after_refresh() {
    let tree = tree();
    let latex = kpse(&tree, "pdflatex");
    assert!(found(&latex, "shared.tex", Format::Tex).is_some());
    std::fs::remove_file(tree.root.join("dist/tex/generic/shared/shared.tex")).unwrap();
    latex.refresh();
    assert_eq!(found(&latex, "shared.tex", Format::Tex), None);
}

#[test]
fn handles_resolve_dot_against_their_own_directory() {
    let tree = tree();
    let a = kpse(&tree, "pdflatex");
    let b = a.with_current_dir(tree.root.join("doc-b"));
    assert_eq!(found(&a, "doc", Format::Tex), Some("./doc.tex".to_string()));
    assert_eq!(found(&b, "doc", Format::Tex), Some("./doc.tex".to_string()));
    write(&tree.root.join("doc-b/article.cls"), "local");
    write(&tree.root.join("doc-b/only-b.sty"), "local");
    assert_eq!(found(&b, "article.cls", Format::Tex), Some("./article.cls".to_string()));
    assert_eq!(
        found(&a, "article.cls", Format::Tex),
        Some(format!("{}/user/tex/latex/article.cls", tree.root.display()))
    );
    assert_eq!(found(&b, "only-b.sty", Format::Tex), Some("./only-b.sty".to_string()));
    assert_eq!(found(&a, "only-b.sty", Format::Tex), None);
}

#[test]
fn environment_overrides_extend_the_configured_path() {
    let tree = tree();
    let extra = tree.root.join("extra");
    write(&extra.join("deep/extra.sty"), "x");
    let latex = Kpse::builder("pdflatex")
        .env(Default::default())
        .env_var("TEXMFCNF", &tree.root.join("web2c").to_string_lossy())
        .env_var("TEXINPUTS", &format!("{}//:", extra.display()))
        .current_dir(tree.root.join("doc-a"))
        .build();
    assert_eq!(found(&latex, "extra", Format::Tex), None);
    assert_eq!(found(&latex, "extra.sty", Format::Tex), Some(format!("{}/deep/extra.sty", extra.display())));
    assert!(found(&latex, "article.cls", Format::Tex).is_some());
    assert!(latex.search_path(Format::Tex).starts_with(&format!("{}//:.:", extra.display())));
}

#[test]
fn shared_across_threads() {
    fn assert_send_sync<T: Send + Sync + Clone>() {}
    assert_send_sync::<Kpse>();
    let tree = tree();
    let latex = kpse(&tree, "pdflatex");
    std::thread::scope(|scope| {
        for _ in 0..4 {
            let latex = latex.clone();
            scope.spawn(move || {
                for _ in 0..200 {
                    assert!(latex.find("article.cls", Format::Tex).is_some());
                }
            });
        }
        scope.spawn(|| latex.refresh());
    });
}

#[test]
fn names_with_a_suffix_come_from_the_database_and_from_trees_without_one() {
    let tree = tree();
    let latex = kpse(&tree, "pdflatex");
    assert_eq!(latex.names_with_suffix(".cls", Format::Tex), ["article"]);
    assert_eq!(latex.names_with_suffix(".sty", Format::Tex), ["mine"], "unlisted.sty is in no database");
    assert_eq!(latex.names_with_suffix(".tex", Format::Tex), ["doc", "shared"], "plain.tex is not on LaTeX's path");
}
