"use strict";

const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const { createHash } = require("node:crypto");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");

const releaseRoot = path.resolve(__dirname, "..");
const version = "0.6.0-dev.16";
const target = process.platform === "darwin" ? "aarch64-apple-darwin" : "x86_64-unknown-linux-gnu";
const installer = process.env.TEST_INSTALLER || path.join(releaseRoot, "install-incan.sh");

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
    PATH: `${bin}:${process.env.PATH}`,
    TMPDIR: root,
    INCAN_TOOLCHAIN_MANIFEST: manifestPath,
    INCAN_INSTALL_VERSION: version,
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

  file("fixture-tools/cosign", `#!/bin/bash
set -eu
[ "$1" = verify-blob ] && [ "$2" = --new-bundle-format ] && [ "$3" = --bundle ]
[ "$(cat "$4")" = verified ] || { echo "manifest signature refused" >&2; exit 31; }
[ "$5" = --certificate-identity ]
[ "$6" = "https://github.com/encero-systems/incan/.github/workflows/release.yml@refs/tags/v$INCAN_INSTALL_VERSION" ]
[ "$7" = --certificate-oidc-issuer ] && [ "$8" = https://token.actions.githubusercontent.com ]
[ -s "$9" ]
`);
  fs.chmodSync(path.join(bin, "cosign"), 0o755);
  const archive = file(`toolchain-${target}.tar.zst`, "archive contents");
  file(`${archive.file}.sigstore.json`, "native signature sidecar");
  const incan = file(`incan-${target}`, `#!/bin/bash
set -eu
[ "$#" = 3 ] && [ "$1" = toolchain ] && [ "$2" = install ]
[ "$(cat "$3")" = "archive contents" ]
[ "$(cat "$3.sigstore.json")" = "native signature sidecar" ]
printf 'install\n' >> "$TEST_NATIVE_INSTALLS"
if [ "\${TEST_NATIVE_REFUSAL:-}" = yes ]; then
  echo "native installer refused" >&2
  exit 42
fi
printf '#!/bin/bash\nset -eu\nprintf "incan[%%s] %%s\\n" "$INCAN_HOME" "$*"\n' > "$INCAN_HOME/bin/incan"
chmod +x "$INCAN_HOME/bin/incan"
`);
  const lsp = file(`incan-lsp-${target}`, '#!/bin/bash\nprintf "lsp[%s] %s\\n" "$INCAN_HOME" "$*"\n');
  const manifest = { schema_version: 1, release: `v${version}`, target, archive, incan, lsp };
  file("manifest.json", JSON.stringify(manifest));
  file("manifest.json.sigstore.json", "verified");

  const run = (program, args, overrides = {}) =>
    spawnSync(program, args, { env: { ...env, ...overrides }, encoding: "utf8" });
  const shell = (args, overrides) => run("bash", [installer, ...args], overrides);
  return { root, home, links, manifestPath, manifest, installs, file, run, shell };
}

function succeeded(result) {
  assert.equal(result.status, 0, result.stderr);
}

test("the shell verifies a local override and hands the archive and sidecar to the native installer", (t) => {
  const site = fixture(t);
  const override = path.join(site.root, "offline archive");
  fs.copyFileSync(path.join(site.root, site.manifest.archive.file), override);
  const rejected = site.shell(["--archive", override], { TEST_NATIVE_REFUSAL: "yes" });
  assert.equal(rejected.status, 42, rejected.stderr);
  assert.match(rejected.stderr, /native installer refused/);
  assert.deepEqual(fs.readdirSync(site.links), []);
  assert.deepEqual(fs.readdirSync(site.home), ["bin"]);
  assert.deepEqual(fs.readdirSync(site.home + "/bin"), []);
  succeeded(site.shell(["--archive", override]));
  assert.equal(fs.readlinkSync(path.join(site.links, "incan")), path.join(site.home, "bin", "incan"));
  assert.equal(fs.readFileSync(site.installs, "utf8"), "install\ninstall\n");
});

test("manifest and asset failures refuse before bootstrap", (t) => {
  const site = fixture(t);
  site.file("manifest.json.sigstore.json", "unverified");
  assert.match(site.shell([]).stderr, /manifest signature refused/);
  site.file("manifest.json.sigstore.json", "verified");
  site.file("manifest.json", JSON.stringify({ ...site.manifest, target: "another-host" }));
  assert.match(site.shell([]).stderr, /invalid package manifest/);
  site.file("manifest.json", JSON.stringify(site.manifest) + "\n" + JSON.stringify(site.manifest));
  assert.match(site.shell([]).stderr, /expected one package manifest/);
  site.file("manifest.json", JSON.stringify(site.manifest));
  site.file(site.manifest.incan.file, "unexpected bootstrap");
  assert.match(site.shell([]).stderr, /checksum mismatch for incan-/);
  assert.equal(fs.existsSync(site.installs), false);
});

test("dry run reads a single plan without fetching assets or creating a home", (t) => {
  const site = fixture(t);
  fs.unlinkSync(path.join(site.root, site.manifest.archive.file));
  const result = site.shell(["--dry-run", `--manifest=${site.manifestPath}`]);
  succeeded(result);
  assert.match(result.stdout, new RegExp(site.manifest.archive.file));
  assert.equal(fs.existsSync(site.home), false);
});

test("command collisions refuse before provisioning and failed link publication rolls back", (t) => {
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

test("npm and pip use the same first-run refusal, then reuse the native command", (t) => {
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
    fs.copyFileSync(installer, path.join(vendor, "install-incan.sh"));
    const command = (name, args, overrides) => {
      if (ecosystem === "npm") {
        return site.run(process.execPath, [path.join(staged, "bin", name + ".js"), ...args], overrides);
      }
      const entry = name === "incan" ? [] : [name];
      return site.run("python3", ["-m", "incan_toolchain.cli", ...entry, ...args], { PYTHONPATH: pythonPath, ...overrides });
    };

    const refusal = command("incan-lsp", [], { TEST_NATIVE_REFUSAL: "yes" });
    assert.equal(refusal.status, 42, refusal.stderr);
    assert.match(refusal.stderr, /native installer refused/);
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
