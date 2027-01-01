import { existsSync, readdirSync } from 'node:fs';
import { resolve } from 'node:path';
export function packageIds(root = 'character-packs') {
  if (!existsSync(root)) return [];
  return readdirSync(root, { withFileTypes: true })
    .filter(entry => entry.isDirectory() && existsSync(resolve(root, entry.name, 'character.json')))
    .map(entry => entry.name).sort();
}
export function characterAssetPath(input) {
  const path=String(input).replaceAll('\\','/');
  if(existsSync(path))return path;
  const prompt=/^src-tauri\/prompts\/characters\/([^/]+)\/(.*)$/.exec(path);
  if(prompt)return resolve('character-packs',prompt[1],'prompts',prompt[2]);
  if(path.startsWith('public/')) {
    const relative=path.slice(7),name=relative.split('/').at(-1);
    for(const id of packageIds().sort((a,b) => b.length - a.length))if(name.startsWith(id+'-')||name.startsWith(id+'_')||name===id+'.webp')return resolve('character-packs',id,'assets',relative);
  }
  return path;
}
