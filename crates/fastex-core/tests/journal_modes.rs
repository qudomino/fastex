#[path = "../benches/common/mod.rs"]
mod common;

use common::{log_from_first_line, run_to_end};
use std::process::{Command, Stdio};

const SCALE: f64 = 0.02;

fn pdftex_log(name: &str, doc: &str) -> Option<String> {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("journal-modes").join(name);
    std::fs::create_dir_all(&dir).ok()?;
    std::fs::write(dir.join(format!("{}.tex", common::JOB)), doc).ok()?;
    let status = Command::new("pdftex")
        .args(["-ini", "-etex", "-interaction=batchmode", &format!("{}.tex", common::JOB)])
        .current_dir(&dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    status.code()?;
    let log = std::fs::read(dir.join(format!("{}.log", common::JOB))).ok()?;
    Some(log_from_first_line(&log))
}

#[test]
fn journalling_does_not_change_output() {
    for p in common::programs(SCALE) {
        let doc = p.source(true);
        let on = log_from_first_line(&run_to_end(&doc, true).out.log);
        let off = log_from_first_line(&run_to_end(&doc, false).out.log);
        assert_eq!(on, off, "{}: output differs with journalling switched off at run time", p.name);
        if let Some(reference) = pdftex_log(&p.name, &doc) {
            assert_eq!(on, reference, "{}: output differs from pdfTeX's", p.name);
        }
    }
}

#[cfg(not(feature = "no-journal"))]
#[test]
fn replaying_from_a_checkpoint_reproduces_the_state_hash() {
    for p in common::programs(SCALE) {
        let doc = p.source(false);
        let mut d = common::Driver::new(&doc, true, true).unwrap();
        let mut marks = vec![d.mark()];
        let mut hashes = vec![d.e.st.hash()];
        while d.run_segment().unwrap_or_else(|s| panic!("{}: {s:?}\n{}", p.name, String::from_utf8_lossy(&d.e.out.log)))
        {
            marks.push(d.mark());
            hashes.push(d.e.st.hash());
        }
        let end = d.e.st.hash();
        for k in [marks.len() / 2, 0] {
            d.restore(&marks[k]);
            assert_eq!(d.e.st.hash(), hashes[k], "{}: restoring checkpoint {k} restores its hash", p.name);
            marks.truncate(k + 1);
            let mut i = k;
            while d
                .run_segment()
                .unwrap_or_else(|s| panic!("{}: replay {s:?}\n{}", p.name, String::from_utf8_lossy(&d.e.out.log)))
            {
                i += 1;
                marks.push(d.mark());
                assert_eq!(
                    d.e.st.hash(),
                    hashes[i],
                    "{}: replaying from checkpoint {k} diverges at checkpoint {i}",
                    p.name
                );
            }
            assert_eq!(d.e.st.hash(), end, "{}: replaying from checkpoint {k} ends in a different state", p.name);
        }
    }
}
