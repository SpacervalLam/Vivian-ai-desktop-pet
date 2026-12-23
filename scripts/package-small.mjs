import { spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { createHash, X509Certificate } from 'node:crypto';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const { TAURI_SIGNING_PRIVATE_KEY, TAURI_SIGNING_PRIVATE_KEY_PATH, TAURI_SIGNING_PRIVATE_KEY_PASSWORD, ...buildEnv } = process.env;

function run(command, args) {
  const result = spawnSync(command, args, { env: buildEnv, stdio: 'inherit', shell: process.platform === 'win32' });
  if (result.status !== 0) process.exit(result.status || 1);
}

function parseNshDefines(filePath) {
  const out = {};
  const text = readFileSync(filePath, 'utf8');
  for (const line of text.split(/\r?\n/)) {
    const match = line.match(/^\s*!define\s+([A-Z0-9_]+)\s+"([^"]+)"/);
    if (match) out[match[1]] = match[2];
  }
  return out;
}

function buildModernInstaller() {
  delete buildEnv.VIVIAN_SETUP_DEV_CERT;
  if (sparse) {
    const der = readFileSync('tmp/sparse/setup.cer');
    if (der.length) {
      const cert = new X509Certificate(der);
      const signer = spawnSync('pwsh', ['-NoProfile', '-Command',
        '[Convert]::ToBase64String((Get-AuthenticodeSignature -LiteralPath tmp/sparse/identity.msix).SignerCertificate.RawData)'],
        { encoding: 'utf8', env: buildEnv });
      if (signer.status !== 0 || signer.stdout.trim() !== der.toString('base64')
          || !der.equals(cert.raw) || cert.ca || !cert.verify(cert.publicKey)) {
        throw new Error('The embedded public certificate must match the self-signed sparse package signer.');
      }
      buildEnv.VIVIAN_SETUP_DEV_CERT = join(process.cwd(), 'tmp/sparse/setup.cer');
    }
  }
  run('cargo', [
    'build',
    '--release',
    '--locked',
    '--manifest-path',
    'src-tauri/installer/Cargo.toml',
    '--target-dir',
    'src-tauri/installer/target',
  ]);
  const exePath = 'src-tauri/installer/target/release/vivian-installer.exe';
  if (!existsSync(exePath)) {
    throw new Error('Modern installer executable missing after cargo build');
  }
  return exePath;
}

function assembleModernSetup(bootstrapperPath, nsisPath, outPath, version) {
  const charDefs = parseNshDefines('tmp/setup-character-packages.nsh');
  const resDefs = parseNshDefines('src-tauri/windows/resource-packages.nsh');

  const metadata = {
    version,
    productName: 'Vivian',
    githubRepo: 'SpacervalLam/Vivian-ai-desktop-pet',
    characters: [
      { id: 'vivian', name: 'Vivian', switchName: 'VIVIAN', subtitle: '', accent: '#45d8e8', filename: charDefs.SETUP_VIVIAN_ZIP },
      { id: 'nana', name: 'Nana', switchName: 'NANA', subtitle: '', accent: '#f48fb1', filename: charDefs.SETUP_NANA_ZIP },
      { id: 'chatgpt', name: 'ChatGPT', switchName: 'CHATGPT', subtitle: '', accent: '#4ade80', filename: charDefs.SETUP_CHATGPT_ZIP },
      { id: 'claude', name: 'Claude', switchName: 'CLAUDE', subtitle: '', accent: '#f59e6c', filename: charDefs.SETUP_CLAUDE_ZIP },
      { id: 'deepseek', name: 'DeepSeek', switchName: 'DEEPSEEK', subtitle: '', accent: '#60a5fa', filename: charDefs.SETUP_DEEPSEEK_ZIP },
    ],
    resources: [
      { id: 'fonts', label: '手写字体包', description: 'Ma Shan Zheng', switchName: 'FONTS', filename: resDefs.FONTS_PACKAGE },
    ],
  };

  for (const ch of metadata.characters) {
    if (!ch.filename) throw new Error(`Missing character zip definition for ${ch.id}`);
  }
  for (const res of metadata.resources) {
    if (!res.filename) throw new Error(`Missing resource zip definition for ${res.id}`);
  }

  const bootstrapperBytes = readFileSync(bootstrapperPath);
  const nsisBytes = readFileSync(nsisPath);
  const metaBytes = Buffer.from(JSON.stringify(metadata), 'utf8');
  const trailer = Buffer.alloc(32);
  trailer.writeBigUInt64LE(BigInt(nsisBytes.length), 0);
  trailer.writeBigUInt64LE(BigInt(metaBytes.length), 8);
  trailer.write('VIVIAN_SETUP_V1\0', 16, 'ascii');

  writeFileSync(outPath, Buffer.concat([bootstrapperBytes, nsisBytes, metaBytes, trailer]));
}

function packageOnlineUpdate(setupPath, version, publicKey) {
  const temporary = mkdtempSync(join(tmpdir(), 'vivian-update-sign-'));
  const manifestPath = join(temporary, 'manifest.json');
  try {
    const installer = readFileSync(setupPath);
    const manifest = JSON.stringify({
      version,
      windows_x64: {
        bytes: installer.length,
        sha256: createHash('sha256').update(installer).digest('hex'),
      },
    });
    writeFileSync(manifestPath, manifest);
    const cli = fileURLToPath(new URL('../node_modules/@tauri-apps/cli/tauri.js', import.meta.url));
    const signed = spawnSync(process.execPath, [cli, 'signer', 'sign', manifestPath], {
      env: { ...process.env, TAURI_SIGNING_PRIVATE_KEY_PASSWORD: TAURI_SIGNING_PRIVATE_KEY_PASSWORD ?? '' },
    });
    if (signed.status !== 0) throw new Error('Could not sign the update manifest. Check the Tauri signing key and password.');
    const signature = readFileSync(`${manifestPath}.sig`, 'utf8').trim();
    const keyBytes = Buffer.from(Buffer.from(publicKey, 'base64').toString('utf8').split(/\r?\n/)[1] ?? '', 'base64');
    const signatureBytes = Buffer.from(Buffer.from(signature, 'base64').toString('utf8').split(/\r?\n/)[1] ?? '', 'base64');
    if (keyBytes.length !== 42 || signatureBytes.length !== 74 || !keyBytes.subarray(2, 10).equals(signatureBytes.subarray(2, 10))) {
      throw new Error('VIVIAN_UPDATE_PUBLIC_KEY does not match the manifest signing key.');
    }
    const output = `release/app-updates/v${version}`;
    mkdirSync(output, { recursive: true });
    copyFileSync(setupPath, `${output}/Vivian_${version}_x64-update.exe`);
    writeFileSync(`${output}/vivian-update.json`, JSON.stringify({ manifest, signature }, null, 2) + '\n');
    console.log(`[release] Upload both files in ${output} to the GitHub Release tagged v${version}.`);
  } finally {
    rmSync(`${manifestPath}.sig`, { force: true });
    rmSync(manifestPath, { force: true });
    rmdirSync(temporary);
  }
}

const { version } = JSON.parse(readFileSync('package.json', 'utf8'));
const publicKey = process.env.VIVIAN_UPDATE_PUBLIC_KEY?.trim();
if (Boolean(publicKey) !== Boolean(TAURI_SIGNING_PRIVATE_KEY || TAURI_SIGNING_PRIVATE_KEY_PATH)) {
  throw new Error('Set both VIVIAN_UPDATE_PUBLIC_KEY and a Tauri signing private key to package a signed update.');
}
if (publicKey && !/^\d+\.\d+\.\d+$/.test(version)) throw new Error('Online updates require a stable release version.');
const collectOnly = process.argv.includes('--collect-only');
const sparse = process.argv.includes('--sparse');
const { VIVIAN_SPARSE_PFX, VIVIAN_SPARSE_PASSWORD, VIVIAN_SPARSE_PUBLISHER } = buildEnv;
delete buildEnv.VIVIAN_SPARSE_PFX;
delete buildEnv.VIVIAN_SPARSE_PASSWORD;
delete buildEnv.VIVIAN_SPARSE_PUBLISHER;
if (sparse) {
  buildEnv.VIVIAN_SPARSE_PUBLISHER = VIVIAN_SPARSE_PUBLISHER || 'CN=Vivian';
  if (!collectOnly) {
    const signed = spawnSync('pwsh', ['-NoProfile', '-File', 'scripts/package-msix.ps1', '-Sparse'], {
      stdio: 'inherit', env: { ...buildEnv, VIVIAN_SPARSE_PFX, VIVIAN_SPARSE_PASSWORD },
    });
    if (signed.status !== 0) throw signed.error || new Error('Sparse identity signing failed');
  }
}
if (!collectOnly) {
  run('npm', ['run', 'tauri:build', '--', '--bundles', 'nsis',
    ...(sparse ? ['--config', 'src-tauri/tauri.sparse.conf.json'] : [])]);
}
mkdirSync('release', { recursive: true });
const folder = 'src-tauri/target/release/bundle/nsis';
const setup = `Vivian_${version}_x64-setup.exe`;
const setupPath = `${folder}/${setup}`;
if (!existsSync(setupPath)) throw new Error(`NSIS installer missing for ${version}: ${setupPath}`);
const slimName = setup.replace('-setup.exe', sparse ? '-sparse-setup.exe' : '-small-setup.exe');
// Fonts travel with the Setup archive. Character ZIPs ship individually.
const declared = JSON.parse(readFileSync('src/optional-resources.json', 'utf8'));
const bundledIds = new Set(declared.filter(pack => !pack.download).map(pack => pack.id));
const resourcePacks = JSON.parse(readFileSync('release/resource-packs.json', 'utf8'))
  .filter(pack => bundledIds.has(pack.id));
const published = declared.find(pack => pack.download);
const executable = readFileSync('src-tauri/target/release/vivian.exe');
if (executable.includes(Buffer.from('packageName="com.vivian.desktop.identity"')) !== sparse) {
  throw new Error('EXE package identity does not match requested installer type. Rebuild without --collect-only.');
}
const roomAssets = readdirSync('dist/assets').filter(name => /^MemoryWindow-.*\.(js|css)$/.test(name));
if (roomAssets.length < 2 || roomAssets.some(name => !executable.includes(Buffer.from(name)))) {
  throw new Error('Native executable does not embed the current room assets; run tauri build before publishing');
}
if (publicKey && !executable.includes(Buffer.from(publicKey))) {
  throw new Error('The native executable does not embed this update public key. Rebuild with VIVIAN_UPDATE_PUBLIC_KEY.');
}
if (collectOnly) {
  const inputs = [
    ...(sparse ? ['tmp/sparse/identity.msix', 'tmp/sparse/setup.cer', 'src-tauri/windows/sparse-installer.nsh',
      'src-tauri/windows/sparse-hook.nsh', 'src-tauri/windows/sparse-identity.ps1'] : []),
    'dist/index.html', 'src-tauri/windows/resource-packages.nsh', 'src-tauri/windows/apartment-installer.nsh',
    'src-tauri/windows/character-installer.nsh', 'tmp/setup-character-packages.nsh', 'src-tauri/target/release/vivian.exe',
    ...resourcePacks.map(pack => `release/${pack.filename}`),
  ];
  // Allow a 2s tolerance because tauri build can finalize vivian.exe and the NSIS output within the same second.
  if (inputs.some(path => statSync(path).mtimeMs > statSync(setupPath).mtimeMs + 2000)) throw new Error('Installer is older than current resources; run tauri build/bundle first');
}
// Build modern WebView2 bootstrapper and wrap the verified NSIS payload into a single exe.
const bootstrapperPath = buildModernInstaller();
assembleModernSetup(bootstrapperPath, setupPath, `release/${slimName}`, version);
if (sparse) {
  console.log(`[release] release/${slimName}`);
  if (buildEnv.VIVIAN_SETUP_DEV_CERT) {
    console.warn('Local test build. Setup offers Windows certificate approval for WinRT speech.');
  }
  process.exit(0);
}
const names = [slimName, ...resourcePacks.map(pack => pack.filename)];
const artifacts = names.map(name => ({ name, bytes: statSync(`release/${name}`).size, sha256: createHash('sha256').update(readFileSync(`release/${name}`)).digest('hex') }));
writeFileSync('release/checksums.json', JSON.stringify(artifacts, null, 2)+'\n');
const upgradeHelp = `从旧版覆盖升级：先从系统托盘退出 Vivian，再在安装包所在目录的 PowerShell 中运行 .\\${slimName} /S /UPDATE /R。升级会保留已安装的角色和资源。\r\n`;
writeFileSync('release/安装说明.txt', upgradeHelp + '基础安装：运行 small-setup.exe 后，安装程序会自动扫描项目 GitHub Releases 中的可用角色包并列出（勾选后可在安装时自动下载），也支持点击「选择本地角色包」或直接将任意可用的角色包 ZIP 拖入安装窗口。安装后可在设置中继续导入其他角色包。\r\n可选组件：将需要的配套 ZIP 与安装程序放在同一目录（或点击选择/拖入窗口），开启手写字体包。请勿改 ZIP 文件名。\r\n资源包：' + resourcePacks.map(pack => pack.label + '：' + pack.filename).join('；') + '。\r\n安装后重启应用，可在设置 → 通用查看资源包状态。未安装字体时使用系统字体。\r\n浏览器自动化运行时：在设置 → 插件中按需下载（约 ' + (published?.download?.approx_mb ?? '') + ' MB），或选择本地运行时 ZIP；未安装不影响其他功能。\r\n未勾选的字体组件不会移除已安装版本；卸载程序时会移除这些可选资源。\r\n静默安装 /S 至少搭配 /VIVIAN、/NANA、/CHATGPT、/CLAUDE、/DEEPSEEK 之一，并将对应的角色 ZIP 放在安装程序旁。/FONTS 添加旁边对应的字体 ZIP；/NOFONTS 显式跳过。\r\n');
console.log(JSON.stringify(artifacts, null, 2));
// Keep the downloadable archive in sync with the installer, rather than
// leaving an older same-version ZIP beside newly built loose artifacts.
const archiveName = setup.replace('-setup.exe', '-setup.zip');
const archive = spawnSync('python', ['-c',
  'import sys,json\nfrom pathlib import Path\nfrom zipfile import ZipFile,ZIP_STORED\nroot=Path("release")\nwith ZipFile(root/sys.argv[1],"w",compression=ZIP_STORED) as z:\n for name in json.loads(sys.argv[2]): z.write(root/name,name)\n',
  archiveName, JSON.stringify([...names, 'checksums.json', '安装说明.txt'])], { env: buildEnv, stdio: 'inherit' });
if (archive.status !== 0) throw new Error('Could not create current installer archive');
console.log(`[release] ${archiveName}: ${statSync(`release/${archiveName}`).size} bytes`);
if (publicKey) packageOnlineUpdate(setupPath, version, publicKey);
