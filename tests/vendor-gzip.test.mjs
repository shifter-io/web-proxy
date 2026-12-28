import {test} from 'node:test';
import assert from 'node:assert/strict';
import {execFile} from 'node:child_process';
import {cp, mkdir, mkdtemp, readFile, rm} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';
import {promisify} from 'node:util';
import {gunzipSync} from 'node:zlib';

const root = fileURLToPath(new URL('..', import.meta.url));

test('vendoring writes compressed copies of the final, patched engine files', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'vendor-gzip-'));
  t.after(() => rm(dir, {recursive:true, force:true}));
  await mkdir(join(dir, 'web/runtime'), {recursive:true});
  await cp(join(root, 'scripts/compat'), join(dir, 'scripts/compat'), {recursive:true});
  await cp(join(root, 'web/runtime/public-suffix-list.dat'), join(dir, 'web/runtime/public-suffix-list.dat'));
  await promisify(execFile)(process.execPath, [join(root, 'scripts/vendor.mjs')], {cwd:dir});
  for (const file of ['public-suffix-list.dat', 'vendor/scram/scramjet.all.js', 'vendor/scram/scramjet.sync.js',
    'vendor/scram/scramjet.wasm.wasm', 'vendor/baremux/index.js', 'vendor/baremux/worker.js', 'vendor/libcurl/index.mjs']) {
    const plain = await readFile(join(dir, 'web/runtime', file));
    const packed = await readFile(join(dir, 'web/runtime', `${file}.gz`));
    assert.ok(packed.length < plain.length, file);
    assert.ok(gunzipSync(packed).equals(plain), file);
  }
});
