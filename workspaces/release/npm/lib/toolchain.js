"use strict";

const fs = require("fs");
const path = require("path");
const childProcess = require("child_process");

const root = path.resolve(__dirname, "..");

function installerScript() {
  const bundled = path.join(root, "vendor", "install-incan.sh");
  return fs.existsSync(bundled) ? bundled : path.resolve(root, "..", "install-incan.sh");
}

function runInstaller(args) {
  const env = {
    ...process.env,
    INCAN_INSTALL_VERSION: require("../package.json").version,
    INCAN_HOME: process.env.INCAN_NPM_TOOLCHAIN_HOME || path.join(root, ".incan", "home"),
    INCAN_BIN_DIR: process.env.INCAN_NPM_BIN_DIR || path.join(root, ".incan", "bin"),
    INCAN_INSTALL_TOOLCHAIN_DIR: process.env.INCAN_NPM_TOOLCHAIN_DIR || "",
  };
  const result = childProcess.spawnSync("bash", [installerScript(), ...args], { stdio: "inherit", env });
  if (result.error) {
    throw result.error;
  }
  if (result.signal) {
    process.kill(process.pid, result.signal);
  }
  return result.status === null ? 1 : result.status;
}

function runCommand(command, args) {
  try {
    process.exit(runInstaller(["--run", command, ...args]));
  } catch (error) {
    console.error(`install-incan: ${error.message}`);
    process.exit(1);
  }
}

module.exports = { runCommand, runInstaller };
