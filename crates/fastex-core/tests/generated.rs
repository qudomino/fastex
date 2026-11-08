use std::path::Path;

const GENERATED: [&str; 3] = ["cmd.rs", "codes.rs", "primitives.rs"];
const CHECKSUM_PREFIX: &str = "// fnv1a64 of the text after this header: ";

fn fnv1a64(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf29ce484222325, |h, &b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}

#[test]
fn generated_tables_are_unedited_output_of_gen_primitives() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for name in GENERATED {
        let text = std::fs::read_to_string(src.join(name)).unwrap();
        let (header, body) = text
            .split_once("\n\n")
            .unwrap_or_else(|| panic!("src/{name} has no header; regenerate it with tools/gen_primitives.py"));
        let recorded = header
            .lines()
            .find_map(|l| l.strip_prefix(CHECKSUM_PREFIX))
            .unwrap_or_else(|| panic!("src/{name} has no checksum line; regenerate it with tools/gen_primitives.py"));
        let actual = format!("{:016x}", fnv1a64(body.as_bytes()));
        assert_eq!(
            recorded, actual,
            "src/{name} differs from what tools/gen_primitives.py wrote: regenerate it from pdftex.web \
             (tools/check-generated.sh) and put hand-written constants in another module"
        );
    }
}
