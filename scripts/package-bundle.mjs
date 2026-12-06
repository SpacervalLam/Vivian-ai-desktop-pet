import { createCipheriv, createHash, randomBytes } from 'node:crypto';
import { mkdir, mkdtemp, readFile, readdir, rename, rm, rmdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { zstdCompressSync } from 'node:zlib';

const root = fileURLToPath(new URL('../', import.meta.url));
const dist = join(root, 'dist');
const output = join(root, 'src-tauri');
const bundleName = 'vivian.bundle.enc';
const keyName = 'asset_key.bin';
const indexName = 'vivian.bundle.index.json';
const artifacts = [bundleName, keyName, indexName];
const sha256 = bytes => createHash('sha256').update(bytes).digest('hex');

async function listFiles(directory) {
  const files = [];
  for (const entry of await readdir(join(dist, directory), { withFileTypes: true })) {
    const path = `${directory}/${entry.name}`;
    if (entry.isDirectory()) files.push(...await listFiles(path));
    else if (entry.isFile()) files.push(path);
  }
  return files;
}

async function existingArtifact(name) {
  try {
    return await readFile(join(output, name));
  } catch (error) {
    if (error.code !== 'ENOENT') throw error;
    return null;
  }
}

async function packageBundle() {
  // Read the release-compressed artwork selected by Vite, including native WebP clips.
  const paths = (await listFiles('chibi')).sort();
  for (const id of ['vivian', 'nana']) {
    if (!paths.includes(`chibi/${id}-atlas.webp`)) throw new Error(`dist is missing the ${id} atlas`);
  }
  const inputs = [];
  for (const path of paths) inputs.push({ path, bytes: await readFile(join(dist, path)) });
  const sourceHash = sha256(JSON.stringify(inputs.map(({ path, bytes }) => [path, sha256(bytes)])));

  let previous;
  try { previous = JSON.parse(await existingArtifact(indexName)); } catch (error) {
    if (!(error instanceof SyntaxError)) throw error;
  }
  if (previous?.version === 2 && previous.sourceHash === sourceHash && previous.entries?.length === inputs.length) {
    const key = await existingArtifact(keyName);
    const bundle = await existingArtifact(bundleName);
    if (key?.length === 32 && bundle && sha256(key) === previous.keyHash && sha256(bundle) === previous.bundleHash) {
      console.log(`[bundle] Reusing VBL2 bundle (${paths.length} assets)`);
      return;
    }
  }

  const key = randomBytes(32);
  const header = Buffer.alloc(8);
  header.write('VBL2');
  header.writeUInt32LE(paths.length, 4);
  const index = [header];
  const entries = [];
  const payloads = [];
  let offset = 0;
  for (const { path, bytes } of inputs) {
    const nonce = randomBytes(12);
    const cipher = createCipheriv('aes-256-gcm', key, nonce);
    const ciphertext = Buffer.concat([nonce, cipher.update(zstdCompressSync(bytes)), cipher.final(), cipher.getAuthTag()]);
    const name = Buffer.from(path);
    const nameLength = Buffer.alloc(4);
    nameLength.writeUInt32LE(name.length);
    const lengths = Buffer.alloc(24);
    lengths.writeBigUInt64LE(BigInt(offset));
    lengths.writeBigUInt64LE(BigInt(ciphertext.length), 8);
    lengths.writeBigUInt64LE(BigInt(bytes.length), 16);
    index.push(nameLength, name, lengths);
    entries.push({ path, offset, size: ciphertext.length, plainSize: bytes.length });
    payloads.push(ciphertext);
    offset += ciphertext.length;
  }

  const chunks = [...index, ...payloads];
  const bundleHash = createHash('sha256');
  for (const chunk of chunks) bundleHash.update(chunk);
  const manifest = { version: 2, sourceHash, keyHash: sha256(key), bundleHash: bundleHash.digest('hex'), entries };
  const stagingRoot = join(output, 'assets_enc');
  await mkdir(stagingRoot, { recursive: true });
  const staging = await mkdtemp(join(stagingRoot, 'bundle-'));
  try {
    await writeFile(join(staging, bundleName), chunks);
    await writeFile(join(staging, keyName), key);
    await writeFile(join(staging, indexName), `${JSON.stringify(manifest, null, 2)}\n`);
    // Publish the index last so an interrupted replacement leaves a build error.
    await rm(join(output, indexName), { force: true });
    for (const name of artifacts) await rename(join(staging, name), join(output, name));
  } finally {
    for (const name of artifacts) await rm(join(staging, name), { force: true });
    await rmdir(staging);
  }
  console.log(`[bundle] Packaged ${paths.length} assets into VBL2`);
}

await packageBundle();
