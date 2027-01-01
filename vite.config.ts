import { defineConfig, type Plugin, type ResolvedConfig } from "vite";
import react from "@vitejs/plugin-react";
import { resolve, join, dirname } from "node:path";
import { cpSync, existsSync, mkdirSync } from "node:fs";

const host = process.env.TAURI_DEV_HOST;

/** 仅将运行时使用的静态资源复制到构建目录。 */
interface KeepEntry {
  required?: boolean;
  /** public 下的相对路径，可以是文件或目录。 */
  path: string;
}

function copyPublicAssets(): Plugin {
  let config: ResolvedConfig;
  const KEEP: KeepEntry[] = [
    // Character stickers ship exclusively in their owning packages.
    { path: "fonts" },
    { path: "wallpapers/riverside-original-enhanced.webp", required: true },
    { path: "wallpapers/manhattan-dusk.webp", required: true },
    { path: "icons" },
    { path: "favicon.ico" },
  ];

  return {
    name: "copy-public-assets",
    apply: "build",
    configResolved(resolved) {
      config = resolved;
    },
    closeBundle() {
      const publicDir = config.publicDir;
      const outDir = resolve(config.root, config.build.outDir);
      const missing: string[] = [];
      for (const entry of KEEP) {
        const src = join(publicDir, entry.path);
        if (!existsSync(src)) {
          if (entry.required) throw new Error(`[copy-public-assets] 缺少必需的手机图片资源: ${entry.path}`);
          missing.push(entry.path);
          continue;
        }
        const destination = join(outDir, entry.path);
        mkdirSync(dirname(destination), { recursive: true });
        cpSync(src, destination, { recursive: true });
      }
      console.log(`[copy-public-assets] 已复制明文资源: ${KEEP.length - missing.length}/${KEEP.length}`);
      if (missing.length > 0) {
        console.warn(
          `[copy-public-assets] 白名单条目在 public 下不存在，已跳过: ${missing.join(", ")}\n` +
            `  若资源目录已改名或删除，请同步更新 KEEP，否则运行时会静默 404。`,
        );
      }
    },
  };
}

export default defineConfig(async () => ({
  plugins: [react(), copyPublicAssets()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: host || false,
    hmr: host
      ? {
          protocol: "ws",
          host,
          port: 1421,
        }
      : undefined,
    watch: {
      ignored: ["**/src-tauri/**", "**/tmp/**", "**/temp/**", "**/output/**", "**/.webview-data/**"],
    },
  },
  build: {
    // 关闭默认的全量 public 拷贝，明文资源改由 copy-public-assets 按白名单复制
    copyPublicDir: false,
    // dist 是纯构建产物目录：chunk 名带内容 hash，旧版本不会被同名覆盖，
    // 不清空就会随构建轮次持续累积并原样进安装包
    emptyOutDir: true,
    // WebView2 为常青 Chromium，无需兼容旧浏览器
    target: "es2022",
    chunkSizeWarningLimit: 1000,
    rollupOptions: {
      input: resolve(process.cwd(), "index.html"),
      output: {
        // 按稳定 vendor 分组拆包，便于多 Tauri 窗口之间共享缓存、并行加载：
        // - react/tauri/i18n：高频稳定依赖，各自独立缓存
        // - 其余依赖保持 Vite 默认拆包，异步 chunk 按需加载
        manualChunks(id) {
          if (!id.includes("node_modules")) return;
          if (id.includes("@tauri-apps")) return "tauri";
          // Match package roots; Pierre's /dist/react/ entry points stay lazy.
          if (/\/node_modules\/(react|react-dom|react-is|scheduler|zustand)\//.test(id.replace(/\\/g, "/"))) {
            return "react";
          }
          if (id.includes("/i18next/") || id.includes("/react-i18next/")) {
            return "i18n";
          }
          // 其余依赖（含 mermaid 等动态 import 的库）保持 Vite 默认拆包，
          // 让异步 chunk 按需加载，不合并成单一巨型 vendor 包。
        },
      },
    },
  },
}));
