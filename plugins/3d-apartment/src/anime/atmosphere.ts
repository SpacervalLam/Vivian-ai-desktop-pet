/**
 * 大气状态的唯一真源。
 *
 * 旧实现里 `scene.fog` 有三处写入：RoomScene 的 roomFog、RoomScene.setEnvironment、
 * districtArt.setEnvironment。最后一次写入来自 districtArt（near 85 / far 300），
 * 把 `dormLayout.json` 里 postfx.fog 配的 18 / 115 整个盖掉——配置改了画面不动，
 * 而且按时段调雾时两套参数互相打架。现在：
 *   - 距离基准只从 postfx.fog 读，时段/天气只做倍率；
 *   - 天空色只从 skyPalette 出，雾色跟着地平线走，远景不会和天空断成两条色带；
 *   - 只有 RoomScene 写 scene.fog，districtArt 只读本模块、不再碰全局状态。
 */
import * as THREE from 'three';

export interface FogSpec {
  color?: string;
  near?: number;
  far?: number;
}

export interface SkyPalette {
  top: string;
  /** 中层色带：暮色的紫就压在这一段。两段渐变做不出蓝紫暮色。 */
  mid: string;
  horizon: string;
  /** 雾色。默认跟 horizon，暮色单独给一个更深的蓝紫，让远景融进夜空而不是粉雾。 */
  fog?: string;
  /** 太阳方向（归一化世界向量，与 RoomScene 主光对齐） */
  sunDir: [number, number, number];
  /** 太阳辉光与云层受光高光色 */
  sunColor: string;
  /** 云层背光暗部色 */
  cloudShade: string;
  /** 暮色散射强度（0..1） */
  dusk: number;
  night: number;
  cloud: number;
  glow: number;
}

/**
 * 时段 / 天气 → 天空与雾色。原来散在 districtArt.setEnvironment 里的字面量集中到这里。
 *
 * morning 清透晨蓝 + 东侧暖阳；noon 通透晴空；dusk 蓝紫暮空 + 西侧低角度金霞；
 * night 深邃蓝夜 + 星月清辉。
 */
export function skyPalette(period: string, weather: string): SkyPalette {
  const overcast = weather === 'storm';
  const drizzle = weather === 'drizzle';
  const night = period === 'night';
  const dusk = period === 'dusk';
  const morning = period === 'morning';
  const sunDir: [number, number, number] = morning
    ? [0.78, 0.36, 0.51]
    : dusk
      ? [-0.82, 0.21, 0.53]
      : night
        ? [0.42, 0.68, -0.60]
        : [-0.36, 0.84, 0.41];
  const base = {
    sunDir,
    dusk: dusk ? 1 : morning ? 0.45 : 0,
    night: night ? 1 : 0,
    cloud: weather === 'clear' ? .36 : overcast ? .96 : .76,
    glow: night ? 1.55 : dusk ? .95 : 0,
  };
  if (overcast) {
    return {
      ...base,
      top: '#182838', mid: '#2b3b4c', horizon: '#4f6573', fog: '#485d6b',
      sunColor: '#9fb4c2', cloudShade: '#263442',
    };
  }
  if (night) {
    return {
      ...base,
      top: '#081026', mid: '#1d2850', horizon: '#324268', fog: '#212b48',
      sunColor: '#a8c6e8', cloudShade: '#18223e',
    };
  }
  if (dusk) {
    // Rainy twilight (Ref #3): deep cobalt-indigo clouds with soft rose-lavender horizon glow
    return {
      ...base,
      top: drizzle ? '#1a2759' : '#17214d',
      mid: drizzle ? '#45538f' : '#564785',
      horizon: drizzle ? '#c58fa8' : '#c88d9b',
      fog: drizzle ? '#48527d' : '#524b74',
      sunColor: drizzle ? '#f5a882' : '#ffb778',
      cloudShade: drizzle ? '#323f72' : '#3d3464',
    };
  }
  if (morning) {
    return {
      ...base,
      top: '#3474b0', mid: '#7db0d4', horizon: '#dfdad0', fog: '#bfd3dc',
      sunColor: '#ffe0a8', cloudShade: '#7d98b0',
    };
  }
  return {
    ...base,
    top: drizzle ? '#3b6d96' : '#2f78be',
    mid: drizzle ? '#799db5' : '#7cb5df',
    horizon: drizzle ? '#b2c6cf' : '#cbe2ea',
    fog: drizzle ? '#a6bbc5' : '#bdd6e1',
    sunColor: drizzle ? '#dce7ee' : '#fff8e2',
    cloudShade: drizzle ? '#6e8496' : '#89a8c4',
  };
}

/**
 * 分档倍率。分子是旧 districtArt 的绝对值（暴雨 32/140、夜 55/230），
 * 分母是当前晴天基准（85/300）——折算成倍率后，改 postfx.fog 一个数字，
 * 三个时段会按同一比例跟着变，不再各写一份。
 */
const FOG_SCALE: Record<string, { near: number; far: number }> = {
  storm: { near: 32 / 85, far: 140 / 300 },
  night: { near: 55 / 85, far: 230 / 300 },
  clear: { near: 1, far: 1 },
};

/** 唯一的 THREE.Fog 构造器。返回 null 表示 postfx 里没配雾。 */
export function fogFor(
  spec: FogSpec | null | undefined,
  period: string,
  weather: string,
  sky: SkyPalette,
  fallbackNear: number,
  fallbackFar: number,
): THREE.Fog | null {
  if (!spec) return null;
  const scale = weather === 'storm' ? FOG_SCALE.storm : period === 'night' ? FOG_SCALE.night : FOG_SCALE.clear;
  const color = new THREE.Color(sky.fog ?? sky.horizon);
  if (spec.color) color.lerp(new THREE.Color(spec.color), 0.12);
  return new THREE.Fog(color, (spec.near ?? fallbackNear) * scale.near, (spec.far ?? fallbackFar) * scale.far);
}
