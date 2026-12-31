#!/usr/bin/env node
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ext = process.platform === 'win32' ? '.exe' : '';
const bundledBin = path.join(__dirname, 'native', `kite-space${ext}`);

const targetBin = fs.existsSync(bundledBin) ? bundledBin : `kite-space${ext}`;
const res = spawnSync(targetBin, process.argv.slice(2), {
  stdio: 'inherit',
  windowsHide: true,
});

if (res.error) {
  console.error(
    `kite-space native binary not found (${res.error.message}). Reinstall @kite-code/space or run install.sh / install.ps1.`,
  );
  process.exit(1);
}

process.exit(typeof res.status === 'number' ? res.status : 1);
