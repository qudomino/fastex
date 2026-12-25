//! File lookup with an output directory, against what pdfTeX of TeX Live 2025 opened
//! with `-output-directory=out` for the same names, as its `-recorder` listed them.

use fastex_core::input::FileSystem;

#[test]
fn names_are_tried_as_they_are_in_the_output_directory_first() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("out")).unwrap();
    for name in ["chapter.tex", "main.bbl", "out/chapter.tex", "out/main.bbl", "out/only.tex", "out/plain"] {
        std::fs::write(dir.path().join(name), name).unwrap();
    }
    let mut fs = FileSystem::new(dir.path());
    let beside = |found: Option<String>| found.map(|f| f.trim_start_matches("./").to_string());
    assert_eq!(beside(fs.find("main.bbl")).as_deref(), Some("main.bbl"));
    fs.set_output_directory("./out/");
    for (name, found) in [
        ("chapter", Some("chapter.tex")),
        ("chapter.tex", Some("out/chapter.tex")),
        ("main.bbl", Some("out/main.bbl")),
        ("./main.bbl", Some("out/main.bbl")),
        ("plain", Some("out/plain")),
        ("only.tex", Some("out/only.tex")),
        ("only", None),
    ] {
        assert_eq!(beside(fs.find(name)).as_deref(), found, "{name}");
    }
}

#[test]
fn files_the_job_writes_hide_those_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("out")).unwrap();
    std::fs::write(dir.path().join("out/main.aux"), "saved").unwrap();
    let mut fs = FileSystem::new(dir.path());
    fs.set_output_directory("out");
    let read = |fs: &FileSystem| fs.read(&fs.find("main.aux").unwrap()).unwrap().bytes().to_vec();
    assert_eq!(read(&fs), b"saved");
    fs.add_written(fs.written_name("main.aux"), b"written".to_vec().into());
    assert_eq!(read(&fs), b"written");
}
