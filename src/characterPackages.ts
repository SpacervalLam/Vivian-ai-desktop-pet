import { convertFileSrc, invoke } from '@tauri-apps/api/core';
import { registerCharacters } from './characters';
import type { ChibiAnimationSpec } from './chibi/motionRegistry';

type FrameTable = Record<string, number[][]>;
interface CharacterPlacement {
  scale: number;
  translateY: number;
}
export interface CharacterBubbleTheme {
  background: string;
  textColor: string;
  tailColor: string;
  shadow: string;
  crossBorderColor: string;
}
/** 角色包可选的行为导演覆盖项；缺省时沿用内置角色节奏。 */
export interface CharacterCompanionProfile {
  peekDelayMs?: number;
  peekMs?: number;
  forgiveDelayMs?: number;
  glowDelayMs?: number;
  patience?: number;
  warmthHalfLifeMs?: number;
  peekMotion?: string;
  calmMotion?: string;
  glowMotion?: string;
}
interface CharacterVisuals {
  accent?: string;
  bubbleTheme?: CharacterBubbleTheme;
  cssPoseMotion?: boolean;
  busyLoopPhone?: boolean;
  blinkPatches?: Record<string, {
    readonly x: number;
    readonly y: number;
    readonly row: number;
    readonly rows: number;
    readonly offsetY?: readonly number[];
  }>;
  notificationNotes?: [number, number];
  defaultSize?: CharacterPlacement;
  bottomDock?: CharacterPlacement;
  idleRoutine?: 'sleep' | 'tend';
  thinkingLoopStart?: number;
  walkCycleTravelPx?: Partial<Record<'left' | 'right', number>>;
  companion?: CharacterCompanionProfile;
}
export interface CharacterPackageManifest {
  pending_update?: boolean;
  idle_path?: string;
  avatar_path?: string;
  independent_directions?: boolean;
  format: number;
  id: string;
  name: string;
  version: string;
  /**
   * 图集格位边长（像素）。母版是 512，发布包由 `scripts/compress-chibi.mjs` 按
   * `RELEASE_CELL` 降到 320；旧的 `animations: {}` 角色包没有这个字段，Rust 侧
   * 用 `master_cell()` 兜底成 512，这里同样以 512 为默认。
   */
  cell_size?: number;
  files: Record<string, string>;
  anchors: FrameTable;
  scales: FrameTable;
  animations?: Record<string, Omit<ChibiAnimationSpec, 'kind' | 'characterOverrides'>>;
  presentation?: CharacterVisuals & Record<string, unknown>;
}
interface LoadedPackage {
  manifest: CharacterPackageManifest;
  root: string;
}
export interface CharacterPackageStatus {
  active: LoadedPackage[];
  installed: CharacterPackageManifest[];
  errors?: string[];
  initialized?: string[];
  initializing?: boolean;
  pending_cleanup?: { id: string; ticket: string; error: string }[];
}

function indexPackages(packages: LoadedPackage[]) {
  const manifests = new Map<string, CharacterPackageManifest>();
  const assetRoots = new Map<string, string>();
  const anchors = new Map<string, number[][]>();
  const scales = new Map<string, number[][]>();
  // Insert in reverse so the first active package still owns each shared path.
  for (const { manifest, root } of [...packages].reverse()) {
    manifests.set(manifest.id, manifest);
    for (const path of Object.keys(manifest.files)) assetRoots.set(path, root);
    for (const [path, frames] of Object.entries(manifest.anchors ?? {})) anchors.set(path, frames);
    for (const [path, frames] of Object.entries(manifest.scales ?? {})) scales.set(path, frames);
  }
  return { manifests, assetRoots, anchors, scales };
}

let registry = indexPackages([]);
let requestedRevision = 0;
let appliedRevision = 0;

export async function initializeCharacterPackages(): Promise<void> {
  const revision = ++requestedRevision;
  const { active } = await invoke<CharacterPackageStatus>('character_package_status');
  if (revision < appliedRevision) return;
  registry = indexPackages(active);
  registerCharacters(active.map(pkg => pkg.manifest));
  appliedRevision = revision;
}

export function characterAnimation(id: string, name: string) {
  return registry.manifests.get(id)?.animations?.[name];
}

/** 母版格位。与 Rust 侧 `master_cell()` 一致，旧角色包不带 `cell_size` 时按它兜底。 */
export const MASTER_CELL = 512;

/**
 * 该角色包图集的实际格位边长。
 *
 * 发布包会把母版 512 等比降到 `RELEASE_CELL`（当前 320）。前端绝大多数换算走百分比
 * （`backgroundSize: cols*100%` 把格子拉伸回容器），与格位无关；唯一依赖绝对像素的
 * 量是原生动画的 `pad`——格位外多烤进来的留白，按母版格位去除会算出偏小的百分比，
 * 逐帧偏移随之错位。
 */
export function characterCellSize(id: string): number {
  const declared = registry.manifests.get(id)?.cell_size;
  return typeof declared === 'number' && declared > 0 ? declared : MASTER_CELL;
}

export function characterAssetSource(source: string): string | null {
  const path = `assets/${source.replace(/^\//, '')}`;
  const root = registry.assetRoots.get(path);
  return root === undefined ? null : convertFileSrc(`${root}/${path}`);
}
export function characterFrameData(path: string, kind: 'anchors' | 'scales') {
  return registry[kind].get(path);
}
export function characterPresentation(id: string, kind: 'defaultSize' | 'bottomDock') {
  return registry.manifests.get(id)?.presentation?.[kind];
}
export function characterVisuals(id: string): CharacterVisuals {
  return registry.manifests.get(id)?.presentation ?? {};
}
