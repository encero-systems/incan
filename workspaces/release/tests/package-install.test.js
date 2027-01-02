"use strict";

const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const { createHash } = require("node:crypto");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");

const releaseRoot = path.resolve(__dirname, "..");
// The checked-in package version, which the release stamps from the line's version.
const version = require(path.join(releaseRoot, "npm", "package.json")).version;
// The hosts the bash installer serves; Windows installs with install.ps1, which these tests do not run.
const shellTargets = { darwin: "aarch64-apple-darwin", linux: "x86_64-unknown-linux-gnu" };
const target = shellTargets[process.platform];
const shellTest = target ? test : test.skip;
const signer = `https://github.com/encero-systems/incan/.github/workflows/release.yml@refs/tags/v${version}`;
const template = fs.readFileSync(process.env.TEST_INSTALLER || path.join(releaseRoot, "install-incan.sh"), "utf8");

function fixture(t) {
  const root = fs.mkdtempSync(path.join(__dirname, "fixture-"));
  t.after(() => fs.rmSync(root, { force: true, recursive: true }));
  const bin = path.join(root, "fixture-tools");
  fs.mkdirSync(bin);
  const home = path.join(root, "home with spaces");
  const links = path.join(root, "command links");
  const manifestPath = path.join(root, "manifest.json");
  const installs = path.join(root, "native-installs");
  const env = {
    ...process.env,
    PATH: `${bin}${path.delimiter}${process.env.PATH}`,
    TMPDIR: root,
    INCAN_TOOLCHAIN_MANIFEST: manifestPath,
    INCAN_INSTALL_TOOLCHAIN_DIR: "",
    INCAN_NPM_TOOLCHAIN_DIR: "",
    INCAN_HOME: home,
    INCAN_BIN_DIR: links,
    INCAN_NPM_TOOLCHAIN_HOME: home,
    INCAN_NPM_BIN_DIR: links,
    INCAN_PIP_TOOLCHAIN_HOME: home,
    INCAN_PIP_BIN_DIR: links,
    PYTHONDONTWRITEBYTECODE: "1",
    TEST_NATIVE_INSTALLS: installs,
  };

  function file(name, contents) {
    fs.writeFileSync(path.join(root, name), contents);
    return { file: name, sha256: createHash("sha256").update(contents).digest("hex") };
  }

  for (const dependency of ["cosign", "jq"]) {
    file(`fixture-tools/${dependency}`, `#!/bin/bash\necho "unexpected dependency: ${dependency}" >&2\nexit 31\n`);
    fs.chmodSync(path.join(bin, dependency), 0o755);
  }
  const archive = file(`toolchain-${target}.tar.zst`, "archive contents");
  file(`${archive.file}.sigstore.json`, "native signature sidecar");
  const incan = file(`incan-${target}`, `#!/bin/bash
set -eu
[ "$#" = 3 ]
[ "$1" = toolchain ]
[ "$2" = install ]
[ "$(cat "$3")" = "archive contents" ]
printf 'install\n' >> "$TEST_NATIVE_INSTALLS"
if [ "$(cat "$3.sigstore.json")" != "native signature sidecar" ]; then
  echo "$3 is refused: native signature rejected" >&2
  exit 42
fi
printf '#!/bin/bash\nset -eu\nprintf "incan[%%s] %%s\\n" "$INCAN_HOME" "$*"\n' > "$INCAN_HOME/bin/incan"
chmod +x "$INCAN_HOME/bin/incan"
`);
  const lsp = file(`incan-lsp-${target}`, '#!/bin/bash\nprintf "lsp[%s] %s\\n" "$INCAN_HOME" "$*"\n');
  const manifest = { schema_version: 1, release: `v${version}`, target, archive, incan, lsp };
  const manifestAsset = file("manifest.json", JSON.stringify(manifest));
  const assetPins = [archive, incan, lsp].flatMap(({ file, sha256 }) => [file, sha256]);
  const pins = [target, manifestAsset.sha256, ...assetPins].join(" ");
  file("install.sh", template.replace("@release_tag@", manifest.release)
    .replace("@release_repository@", "encero-systems/incan")
    .replace("@release_signer@", signer)
    .replace("@release_hosts@", pins));
  const installer = path.join(root, "install.sh");

  const run = (program, args, overrides = {}) =>
    spawnSync(program, args, { env: { ...env, ...overrides }, encoding: "utf8" });
  const shell = (args, overrides) => run("bash", [installer, ...args], overrides);
  return { root, home, links, manifestPath, manifest, installs, file, run, shell };
}

function succeeded(result) {
  assert.equal(result.status, 0, result.stderr);
}

shellTest("the shell verifies a local override and hands the archive and sidecar to the native installer", (t) => {
  const site = fixture(t);
  const override = path.join(site.root, "offline archive");
  fs.copyFileSync(path.join(site.root, site.manifest.archive.file), override);
  const sidecar = `${site.manifest.archive.file}.sigstore.json`;
  fs.unlinkSync(path.join(site.root, sidecar));
  assert.match(site.shell(["--archive", override]).stderr, /\.sigstore\.json/);
  assert.equal(fs.existsSync(site.installs), false);
  site.file(sidecar, "refused by fixture verifier");
  const rejected = site.shell(["--archive", override]);
  assert.equal(rejected.status, 42, rejected.stderr);
  assert.match(rejected.stderr, /toolchain-.*\.tar\.zst is refused: native signature rejected/);
  assert.deepEqual(fs.readdirSync(site.links), []);
  assert.deepEqual(fs.readdirSync(site.home), ["bin"]);
  assert.deepEqual(fs.readdirSync(site.home + "/bin"), []);
  site.file(sidecar, "native signature sidecar");
  succeeded(site.shell(["--archive", override]));
  assert.equal(fs.readlinkSync(path.join(site.links, "incan")), path.join(site.home, "bin", "incan"));
  assert.equal(fs.readFileSync(site.installs, "utf8"), "install\ninstall\n");
});

shellTest("manifest and asset failures refuse before bootstrap", (t) => {
  const site = fixture(t);
  site.file("manifest.json", JSON.stringify({ ...site.manifest, release: `v${version}` }));
  assert.match(site.shell([]).stderr, /checksum mismatch for .*manifest\.json/);
  site.file("manifest.json", JSON.stringify(site.manifest));
  site.file(site.manifest.archive.file, "unexpected archive");
  assert.match(site.shell([]).stderr, /checksum mismatch for toolchain-/);
  site.file(site.manifest.archive.file, "archive contents");
  site.file(site.manifest.lsp.file, "unexpected language server");
  assert.match(site.shell([]).stderr, /checksum mismatch for incan-lsp-/);
  site.file(site.manifest.incan.file, "unexpected bootstrap");
  assert.match(site.shell([]).stderr, /checksum mismatch for incan-/);
  assert.equal(fs.existsSync(site.installs), false);
});

shellTest("dry run checks the pinned manifest without fetching payloads or creating a home", (t) => {
  const site = fixture(t);
  fs.unlinkSync(path.join(site.root, site.manifest.archive.file));
  const url = `https://github.com/encero-systems/incan/releases/download/v${version}/package-${target}.json`;
  site.file("fixture-tools/curl", `#!/bin/bash
set -eu
shift "$(($# - 3))"
[ "$1" = "${url}" ]
[ "$2" = -o ]
cp "$TEST_MANIFEST" "$3"
`);
  fs.chmodSync(path.join(site.root, "fixture-tools", "curl"), 0o755);
  const result = site.shell(["--dry-run"], { INCAN_TOOLCHAIN_MANIFEST: "", TEST_MANIFEST: site.manifestPath });
  succeeded(result);
  assert.match(result.stdout, new RegExp(site.manifest.archive.file));
  assert.ok(result.stdout.includes(signer));
  assert.equal(fs.existsSync(site.home), false);
});

shellTest("command collisions refuse before provisioning and failed link publication rolls back", (t) => {
  const site = fixture(t);
  fs.mkdirSync(site.links);
  const oldIncan = path.join(site.links, "incan");
  const oldLsp = path.join(site.links, "incan-lsp");
  fs.symlinkSync("previous/incan", oldIncan);
  fs.writeFileSync(oldLsp, "keep this file");
  assert.match(site.shell([]).stderr, /refusing to replace non-symlink path/);
  assert.equal(fs.readFileSync(oldLsp, "utf8"), "keep this file");
  assert.equal(fs.existsSync(site.installs), false);
  fs.unlinkSync(oldLsp);
  site.file("fixture-tools/ln", `#!/bin/bash
for last; do :; done
case "$last" in */incan-lsp) echo "cannot publish incan-lsp" >&2; exit 1 ;; esac
exec /bin/ln "$@"
`);
  const ln = path.join(site.root, "fixture-tools", "ln");
  fs.chmodSync(ln, 0o755);
  assert.match(site.shell([]).stderr, /cannot publish incan-lsp/);
  assert.equal(fs.readlinkSync(oldIncan), "previous/incan");
  assert.equal(fs.existsSync(oldLsp), false);
  fs.unlinkSync(ln);
  succeeded(site.shell([]));
  succeeded(site.shell([]));
  assert.equal(fs.readlinkSync(oldLsp), path.join(site.home, "bin", "incan-lsp"));
});

shellTest("npm and pip use the same first-run refusal, then reuse the native command", (t) => {
  for (const ecosystem of ["npm", "pip"]) {
    const site = fixture(t);
    site.file("toolchain-version.txt", version + "\n");
    if (ecosystem === "npm") {
      succeeded(site.run(process.execPath, [path.join(releaseRoot, "npm/prepare_package.js"), site.root, "--skip-pack"]));
    } else {
      succeeded(site.run("python3", [path.join(releaseRoot, "pip/prepare_package.py"), site.root, "--skip-build"]));
    }
    const staged = path.join(site.root, `_${ecosystem}-package`);
    const pythonPath = path.join(staged, "src");
    const vendor = ecosystem === "npm" ? path.join(staged, "vendor") : path.join(pythonPath, "incan_toolchain/vendor");
    assert.deepEqual(fs.readFileSync(path.join(vendor, "install-incan.sh")),
      fs.readFileSync(path.join(site.root, "install.sh")));
    const command = (name, args, overrides) => {
      if (ecosystem === "npm") {
        return site.run(process.execPath, [path.join(staged, "bin", name + ".js"), ...args], overrides);
      }
      const entry = name === "incan" ? [] : [name];
      return site.run("python3", ["-m", "incan_toolchain.cli", ...entry, ...args], { PYTHONPATH: pythonPath, ...overrides });
    };

    const sidecar = `${site.manifest.archive.file}.sigstore.json`;
    site.file(sidecar, "refused by fixture verifier");
    const refusal = command("incan-lsp", []);
    assert.equal(refusal.status, 42, refusal.stderr);
    assert.match(refusal.stderr, /native signature rejected/);
    site.file(sidecar, "native signature sidecar");
    const first = command("incan-lsp", ["--stdio"]);
    succeeded(first);
    assert.match(first.stdout, /lsp\[.*\] --stdio/);
    fs.unlinkSync(site.manifestPath);
    const cached = command("incan", ["--version"]);
    succeeded(cached);
    assert.equal(cached.stdout, `incan[${site.home}] --version\n`);
    assert.equal(fs.readFileSync(site.installs, "utf8"), "install\ninstall\n");
  }
});

test("on Windows the npm and pip commands refuse by name before they start bash", (t) => {
  const root = fs.mkdtempSync(path.join(__dirname, "fixture-"));
  t.after(() => fs.rmSync(root, { force: true, recursive: true }));
  const marker = path.join(root, "bash-started");
  const tools = path.join(root, "fixture-tools");
  fs.mkdirSync(tools);
  fs.writeFileSync(path.join(tools, "bash"), `#!/bin/sh\ntouch "${marker}"\n`, { mode: 0o755 });
  const env = { ...process.env, PATH: `${tools}${path.delimiter}${process.env.PATH}`, PYTHONDONTWRITEBYTECODE: "1" };
  const asWindows = process.platform === "win32" ? "" : "Object.defineProperty(process, 'platform', { value: 'win32' });";
  const command = "powershell -NoProfile -ExecutionPolicy Bypass -File install\\.ps1";
  const refusal = new RegExp(`^install-incan: .*on Windows, run the release's installer with ${command},`);
  for (const name of ["incan", "incan-lsp", "install-incan"]) {
    const program = path.join(releaseRoot, "npm", "bin", `${name}.js`);
    const code = `${asWindows} require(${JSON.stringify(program)});`;
    const npm = spawnSync(process.execPath, ["-e", code, "--", "check"], { env, encoding: "utf8" });
    assert.equal(npm.status, 1, npm.stderr);
    assert.match(npm.stderr, refusal);
  }
  const python = process.platform === "win32" ? "python" : "python3";
  const osOverride = process.platform === "win32" ? "" : "import os; os.name = 'nt'; ";
  const pip = spawnSync(python, ["-c", `${osOverride}from incan_toolchain import cli; cli.incan()`], {
    env: { ...env, PYTHONPATH: path.join(releaseRoot, "pip", "src") },
    encoding: "utf8",
  });
  assert.equal(pip.status, 1, pip.stderr);
  assert.match(pip.stderr, refusal);
  assert.equal(fs.existsSync(marker), false);
});
