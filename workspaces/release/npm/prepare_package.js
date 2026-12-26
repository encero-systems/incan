#!/usr/bin/env node

const childProcess = require("child_process");
const fs = require("fs");
const path = require("path");

function fail(message) {
  console.error(`prepare npm package: ${message}`);
  process.exit(1);
}

function usage() {
  console.log(`Prepare the npm toolchain package.

The published package is a reference shim: command entry points plus the bundled
release-generated installer that provisions the verified archive on first invocation. No
toolchain payload is packed into npm, keeping the upload within registry size
limits and matching the pip package's delivery model.

Usage:
  prepare_package.js <dist-dir> [--skip-pack]

The dist directory must contain install.sh and toolchain-version.txt from the
release-bootstrap workflow artifact.
`);
}

const args = process.argv.slice(2);
if (args.includes("-h") || args.includes("--help")) {
  usage();
  process.exit(0);
}
const distArg = args.find((arg) => !arg.startsWith("--"));
if (!distArg) {
  fail("missing dist directory");
}
const skipPack = args.includes("--skip-pack");

const packageDir = __dirname;
const distDir = path.resolve(process.cwd(), distArg);
const versionPath = path.join(distDir, "toolchain-version.txt");
const version = fs.readFileSync(versionPath, "utf8").split(/\r?\n/)[0].trim();
if (!version) {
  fail(`empty toolchain version in ${versionPath}`);
}

const stageDir = path.join(distDir, "_npm-package");
fs.rmSync(stageDir, { recursive: true, force: true });
fs.cpSync(packageDir, stageDir, {
  recursive: true,
  filter: (source) => {
    const name = path.basename(source);
    return (
      name !== "node_modules" &&
      !source.includes(`${path.sep}node_modules${path.sep}`) &&
      name !== "prepare_package.js"
    );
  },
});

const vendorDir = path.join(stageDir, "vendor");
fs.mkdirSync(vendorDir, { recursive: true });
fs.copyFileSync(
  path.join(distDir, "install.sh"),
  path.join(vendorDir, "install-incan.sh"),
);

const packageJsonPath = path.join(stageDir, "package.json");
const packageJson = JSON.parse(fs.readFileSync(packageJsonPath, "utf8"));
packageJson.version = version;
delete packageJson.scripts;
fs.writeFileSync(packageJsonPath, `${JSON.stringify(packageJson, null, 2)}\n`);

// npm's own program beside this Node: `npm` on PATH is a command script on Windows, which Node starts only through a
// shell.
function npmProgram() {
  const prefix = path.dirname(process.execPath);
  const modules =
    process.platform === "win32" ? path.join(prefix, "node_modules") : path.join(prefix, "..", "lib", "node_modules");
  return path.join(modules, "npm", "bin", "npm-cli.js");
}

if (!skipPack) {
  childProcess.execFileSync(process.execPath, [npmProgram(), "pack", stageDir, "--pack-destination", distDir], {
    stdio: "inherit",
  });
}
