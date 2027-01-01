import { packageIds } from './character-asset-path.mjs';
import { readFileSync } from 'node:fs';

// The desktop loads animation definitions and asset paths from installed role packs.
const active = packageIds().map(id => ({
  root: 'character-packs/' + id,
  manifest: JSON.parse(readFileSync('character-packs/' + id + '/character.json','utf8')),
}));
export const packageStatus = JSON.stringify({active});
export const petEntry = {
  contents: `import { initializeCharacterPackages } from './src/characterPackages';
    await initializeCharacterPackages();
    export { ChibiPetCanvas } from './src/components/ChibiPetCanvas';`,
  resolveDir: process.cwd(),
};
