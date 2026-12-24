# Profile-guided optimisation

`tools/pgo.sh` builds `fastex` and `fastex-tex` twice. The first build records how often each part of the code runs while it typesets and edits a set of documents. The compiler uses that record in the second build to decide what to inline and how to arrange the code. In November 2026, the optimised build took 16–22% less time than an ordinary one for the same work.

```sh
rustup component add llvm-tools   # once
tools/pgo.sh
```

The programs are put in `target/pgo/release`. `cargo build --release` still makes an ordinary build.

`tools/pgo-training.txt` lists the training documents, which come from TeX Live's documentation. If you change the list, leave out the documents you measure with, or the result will look better than it is.

To measure the effect, compare running times, since the number of instructions changes little. Run the optimised build and an ordinary one in turn, and a second ordinary build as well, to see how much the times vary by chance.
