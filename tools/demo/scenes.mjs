// The scenes of the recordings in docs/images. The script that records them is not
// part of this repository. It runs Neovim and a browser side by side.
//
// Neovim runs with your own configuration, which must complete with Enter, and the plugin of this checkout.
// $FASTEX_BIN names the program (default: fastex), and $DEMO_FIND_REFERENCES your key for finding references (default: grr).

import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const reading = 1500;
const findReferences = process.env.DEMO_FIND_REFERENCES ?? "grr";
const escape = "\x1b";

const urlFile = (work) => join(work, "url");

const withPreview = {
  project: "project",
  setup: "setup.lua",
  columns: 56,
  rows: 18,
  beside: 410,
  env: ({ work }) => ({
    FASTEX_PLUGIN: fileURLToPath(new URL("../../editors/nvim", import.meta.url)),
    FASTEX_URL_FILE: urlFile(work),
  }),
};

async function openPreview({ type, until, open, pageShows, work }, word) {
  await type(":Fastex preview\r");
  await until("the preview's address", () => existsSync(urlFile(work)) && readFileSync(urlFile(work), "utf8"));
  await open(readFileSync(urlFile(work), "utf8").trim());
  await pageShows(word);
}

export const scenes = {
  preview: {
    ...withPreview,
    file: "preview.tex",
    async prepare(tools) {
      await openPreview(tools, "parabola");
      await tools.type("10G$F,i");
    },
    async play({ type, sleep }) {
      await type(" = 1/2 - 1/3 = 1/6");
      await sleep(700);
      await type([escape, "o"], 300);
      await type("so the region covers one sixth of the unit square.");
    },
  },
  navigation: {
    ...withPreview,
    file: "navigation.tex",
    async prepare(tools) {
      await openPreview(tools, "Graphs");
    },
    async play({ type, click, pageShows, sleep }) {
      await click("odd degree");
      await sleep(reading);
      await type("/chromatic\r");
      await pageShows("chromatic");
      await sleep(600);
    },
  },
  references: {
    ...withPreview,
    file: "references.tex",
    async prepare(tools) {
      await openPreview(tools, "converse");
      await tools.type("17Go");
    },
    async play({ type, pageShows, sleep }) {
      await type("Induction on leaves proves ");
      await type("\\thmref{t", 60);
      await sleep(reading);
      await type("\r");
      await type("}.");
      await pageShows("Induction");
      await sleep(reading);
      await type([escape, "h", "h", "h"], 250);
      await type(findReferences);
      await sleep(reading);
    },
  },
  formatting: {
    ...withPreview,
    file: "formatting.tex",
    rows: 21,
    async prepare(tools) {
      await tools.type(":set scrolloff=0\r7Gzt");
      await openPreview(tools, "Three means");
    },
    async play({ type, shows, sleep }) {
      await sleep(reading);
      await type(":Fastex format\r", 60);
      await shows("  \\item");
      await sleep(2 * reading);
    },
  },
  bibliography: {
    ...withPreview,
    file: "bibliography.tex",
    rows: 25,
    async prepare(tools) {
      await openPreview(tools, "Braking");
      await tools.type(":split refs.bib\r");
    },
    async play({ type, pageShows, sleep }) {
      await type("/Brak\r");
      await sleep(400);
      await type(`cwBreaking${escape}`);
      await pageShows("Breaking");
      await sleep(reading);
      await type("/1891\r");
      await sleep(400);
      await type(`cw1981${escape}`);
      await pageShows("1981");
    },
  },
};
