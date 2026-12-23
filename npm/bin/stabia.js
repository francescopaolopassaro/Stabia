#!/usr/bin/env node
// Starts the Stabia program for this computer: the one in the package, or else the one of the GitHub release of
// this version, downloaded once and checked against its SHA-256.
'use strict';
const { spawnSync } = require('child_process');
const crypto = require('crypto');
const fs = require('fs');
const os = require('os');
const path = require('path');
const { version } = require('../package.json');

const ASSETS = {
  'win32-x64': 'stabia-windows-x86_64.exe',
  'linux-x64': 'stabia-linux-x86_64',
  'darwin-arm64': 'stabia-macos-aarch64',
};
const RELEASE = `https://github.com/francescopaolopassaro/Stabia/releases/download/v${version}`;
const OTHERWISE = 'Build it from source instead: cargo install stabia-ui --locked';

function runnable(file) {
  if (process.platform === 'win32') return true;
  try {
    fs.accessSync(file, fs.constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

async function fetched(url) {
  const answer = await fetch(url);
  if (!answer.ok) throw new Error(`${url}: ${answer.status}`);
  return Buffer.from(await answer.arrayBuffer());
}

/** Written beside and renamed, so a half-written program is never run. */
function keep(file, bytes) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  const part = `${file}.${process.pid}`;
  fs.writeFileSync(part, bytes, { mode: 0o755 });
  fs.renameSync(part, file);
  return file;
}

async function program() {
  const asset = ASSETS[`${process.platform}-${process.arch}`];
  if (!asset) throw new Error(`there is no ready-made program for ${process.platform} ${process.arch}. ${OTHERWISE}`);
  const packed = path.join(__dirname, '..', 'native', asset);
  const cached = path.join(os.homedir(), '.stabia', 'npm', version, asset);
  if (fs.existsSync(packed)) {
    // A package made on Windows loses the permission to run: a copy gets it.
    if (runnable(packed)) return packed;
    return fs.existsSync(cached) ? cached : keep(cached, fs.readFileSync(packed));
  }
  if (fs.existsSync(cached)) return cached;
  console.error(`stabia: downloading ${asset} ${version} …`);
  try {
    const [bytes, sums] = await Promise.all([fetched(`${RELEASE}/${asset}`), fetched(`${RELEASE}/SHA256SUMS`)]);
    const line = sums.toString().split('\n').find((l) => l.trim().split(/\s+\*?/)[1] === asset);
    const got = crypto.createHash('sha256').update(bytes).digest('hex');
    if (!line || line.trim().split(/\s+/)[0].toLowerCase() !== got) throw new Error('the checksum does not match');
    return keep(cached, bytes);
  } catch (e) {
    throw new Error(`could not download the program (${e.message}). ${OTHERWISE}`);
  }
}

program().then(
  (file) => {
    const run = spawnSync(file, process.argv.slice(2), { stdio: 'inherit' });
    if (run.error) {
      console.error(`stabia: ${run.error.message}`);
      process.exit(1);
    }
    process.exit(run.status === null ? 1 : run.status);
  },
  (e) => {
    console.error(`stabia: ${e.message}`);
    process.exit(1);
  },
);
