# Profile-guided optimisation

`tools/pgo.sh` builds `fastex` and `fastex-tex` with profile-guided optimisation (PGO): the compiler lays out and inlines the engine's code by how often each part ran on a training workload. The binaries land in `target/pgo/release`; `cargo build --release` stays an ordinary build.

```sh
rustup component add llvm-tools   # once: provides llvm-profdata for the installed toolchain
tools/pgo.sh
```

## What it does

1. Builds the binaries of `fastex-view`, `fastex-core` and `fastex-pgo` with `-Cprofile-generate`, in `target/pgo/instrumented`.
2. Runs `fastex-pgo-train tools/pgo-training.txt` there. It makes the plain and LaTeX formats, then, for each document of the list, records a run with checkpoints and display lists as the preview does, types a sentence at a quarter, half and three quarters of the body, re-running after each edit, and catches up. The profiles go to `target/pgo/profiles`.
3. Merges them with rustup's `llvm-profdata` into `target/pgo/fastex.profdata`.
4. Builds the same binaries again with `-Cprofile-use`, in `target/pgo`.

The training program is a binary of its own package, built in the same `cargo build` as the shipped binaries, so that `fastex-core` is compiled once with the same features for all of them and its functions carry the same names in the profile and in the optimised build.

## The training documents

`tools/pgo-training.txt` lists 28 documents of TeX Live's `doc/latex` tree, taken from `tools/latex-sweep-corpus.txt` (every thirteenth line). None of them is a document of the benchmark suite, so the suite measures the optimised build on documents it was not trained on. The list is fixed, so two builds from the same commit and TeX Live are trained alike; PGO changes only how fast the engine computes, never what, and the binaries pass the same tests.

## Measuring it

PGO changes code layout, so instructions retired change little while time changes. It is judged by time, in alternating runs against a build with identical flags but no profile, beside a second such build as the noise control (`docs/benchmarks.md`).
