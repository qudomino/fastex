# Profile-guided optimisation

`tools/pgo.sh` builds `fastex` and `fastex-tex` twice. The first build records how often each part of the code runs while it typesets and edits a set of documents. The compiler uses that record in the second build to decide what to inline and how to arrange the code. In our measurements, a pass then took 16–22% less time.

```sh
rustup component add llvm-tools   # once
tools/pgo.sh
```

The programs are put in `target/pgo/release`. `cargo build --release` still makes an ordinary build.

The training documents are listed in `tools/pgo-training.txt` and come from TeX Live's documentation. If you change the list, leave out the documents you use for measuring, because the result would otherwise look better than it is.

To measure the effect, compare running times, since the number of instructions changes little. Alternate between the optimised build and an ordinary one, and include a second ordinary build to see how much the times vary by chance.
