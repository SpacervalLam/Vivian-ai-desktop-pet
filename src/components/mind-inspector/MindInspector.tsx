import { CHARACTER_IDS, type CharacterId } from '../../characters';
/**
 * Mind Inspector 壳组件
 *
 * Large Title 大标题 + 浮动胶囊侧边栏 + 页面切换动画。
 * 侧边栏导航在六个一级页面之间切换，激活态采用填充背景 + 顶部 accent 高亮线。
 */

import React, { useState, useMemo, useEffect, useCallback, useRef } from 'react';
import { useTranslation } from 'react-i18next';
import { listen, emit } from '@tauri-apps/api/event';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { House, Menu } from 'lucide-react';
import { openRoomWindow } from '../../utils/roomWindow';
import { reportInspectorNav } from '../../utils/inspectorAttention';
import { useSpringGlider } from '../../hooks/useSpringGlider';
import {
  NAV_ITEMS,
  type NavKey,
  type NavItem,
} from './design-system';
import { NavigationProvider } from './NavigationContext';
import type { PageParams } from './NavigationContext';
import MemoryPage from './pages/MemoryPage';
import DiaryPage from './pages/DiaryPage';
import NotebookPage from './pages/NotebookPage';
import PlannerPage from './pages/PlannerPage';
import './pages/RecordWorkspace.css';
import './pages/RecordPages.css';
import CodeAgentPage from './pages/CodeAgentPageNew';
import PageErrorBoundary from './PageErrorBoundary';
import './MindInspector.css';
import './pages/WorkbenchPolish.css';

/** 侧边栏单个导航按钮（清新手账贴纸胶囊：图标 + 文字标签） */
const NavButton: React.FC<{
  item: NavItem;
  active: boolean;
  onClick: () => void;
  label?: string;
}> = ({ item, active, onClick, label }) => {
  const { t } = useTranslation();
  const Icon = item.icon;
  return (
    <button
      type="button"
      title={label ?? t(item.labelKey)}
      aria-current={active ? 'page' : undefined}
      onClick={onClick}
      className={`mind-nav-btn ${active ? 'active' : ''}`}
    >
      {active && <span className="mind-nav-active-bar" />}
      <Icon size={20} strokeWidth={active ? 2.2 : 1.8} />
      <span className="mind-nav-label">{label ?? t(item.labelKey)}</span>
    </button>
  );
};

const MindInspector: React.FC = () => {
  const { t, i18n } = useTranslation();
  const [activeNav, setActiveNav] = useState<NavKey>('graph');
  const [keepAliveVisited, setKeepAliveVisited] = useState<{ code: boolean; notebook: boolean }>({
    code: false,
    notebook: false,
  });
  const [todayTick, setTodayTick] = useState(() => new Date().toDateString());
  const [navRevealed, setNavRevealed] = useState(false);
  const [navPinned, setNavPinned] = useState(false);
  const navRef = useRef<HTMLDivElement>(null);
  const navToggleRef = useRef<HTMLButtonElement>(null);
  const navOpen = navRevealed || navPinned;
  useEffect(() => {
    if (!navPinned) return;
    const close = (event: MouseEvent) => {
      if (!navRef.current?.contains(event.target as Node) && !navToggleRef.current?.contains(event.target as Node)) setNavPinned(false);
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') { setNavPinned(false); setNavRevealed(false); navToggleRef.current?.focus(); }
    };
    window.addEventListener('mousedown', close);
    window.addEventListener('keydown', onKey);
    return () => { window.removeEventListener('mousedown', close); window.removeEventListener('keydown', onKey); };
  }, [navPinned]);
  const [pageParams, setPageParams] = useState<PageParams>({});
  const isWorkPage = activeNav === 'code';

  const {
    containerRef: dockCardRef,
    gliderRef: dockGliderRef,
    barRef: dockBarRef,
  } = useSpringGlider<HTMLDivElement>(activeNav, {
    axis: 'vertical',
    activeSelector: '.mind-nav-btn.active',
    layoutSignature: `${i18n.language}|${navOpen ? 1 : 0}`,
  });

  // 把当前页签上报给后端：工作智能体卡在等用户拍板时，靠它判断用户看不看得见
  // 那条提问——用户停在别的页签时，工作页的 coding:question 监听器压根没挂载。
  // 这里必须挂在窗口级组件上（而非工作页组件），否则离开工作页就再也没人上报了。
  useEffect(() => {
    reportInspectorNav(activeNav);
    if (activeNav === 'code' || activeNav === 'notebook') {
      setKeepAliveVisited((prev) => (prev[activeNav] ? prev : { ...prev, [activeNav]: true }));
    }
  }, [activeNav]);

  // 跨午夜自动刷新封面日期印章
  useEffect(() => {
    let timer: number | undefined;
    const scheduleNextMidnight = () => {
      const now = new Date();
      const next = new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1, 0, 0, 2);
      const delay = Math.max(1000, next.getTime() - now.getTime());
      timer = window.setTimeout(() => {
        setTodayTick(new Date().toDateString());
        scheduleNextMidnight();
      }, delay);
    };
    const syncDate = () => {
      const current = new Date().toDateString();
      setTodayTick((prev) => (prev === current ? prev : current));
    };
    scheduleNextMidnight();
    document.addEventListener('visibilitychange', syncDate);
    return () => {
      if (timer !== undefined) window.clearTimeout(timer);
      document.removeEventListener('visibilitychange', syncDate);
    };
  }, []);

  // 将旧分组入口和内部定位目标映射到一级页面。
  const resolveNav = (page: NavKey, params?: PageParams): { key: NavKey; params: PageParams } => {
    const base = params ?? {};
    switch (page) {
      case 'mind':
        return { key: 'graph', params: base };
      case 'overview':
        if (base.sub === 'graph' || base.sub === 'profile') return resolveNav(base.sub, base);
        return { key: 'graph', params: base };
      case 'journal':
        if (base.sub === 'notebook' || base.sub === 'todo' || base.sub === 'scheduler' || base.sub === 'planner') return resolveNav(base.sub, base);
        return { key: 'diary', params: base };
      case 'profile':
        return { key: 'graph', params: { ...base, sub: 'profile' } };
      case 'todo':
      case 'scheduler':
        return { key: 'planner', params: { ...base, sub: page } };
      default:
        return { key: page, params: base };
    }
  };

  const navigateTo = (page: NavKey, params?: PageParams) => {
    const { key, params: resolved } = resolveNav(page, params);
    setActiveNav(key);
    setPageParams(resolved);
  };

  // 读取 URL 参数（首次打开窗口时定位笔记/日记/子视图）+ 监听 memory:navigate 事件
  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    const params = new URLSearchParams(window.location.search);
    const nbId = params.get('nb_id');
    const nbChar = params.get('nb_char');
    const navParam = params.get('nav');

    if (nbId) {
      navigateTo('notebook', {
        notebookId: nbId,
        notebookCharacter: (nbChar as CharacterId) || (CHARACTER_IDS[0] ?? ''),
      });
    } else if (navParam && (['overview', 'journal', 'code', 'mind', 'graph', 'profile', 'diary', 'notebook', 'planner', 'todo', 'scheduler']).includes(navParam)) {
      navigateTo(navParam as NavKey, { workSessionId: params.get('work_session') || undefined, browserRequest: params.get('browser') === '1' ? Date.now() : undefined });
    }
    void (async () => {
      try {
        const stop = await listen<{ page: string; workSessionId?: string; browserRequest?: number; requestId?: string; notebookId?: string; notebookCharacter?: string; diaryId?: string; diaryCharacter?: string }>(
          'memory:navigate',
          (e) => {
            const p = e.payload;
            if (['mind', 'graph', 'profile', 'diary', 'notebook', 'planner', 'todo', 'scheduler', 'code', 'overview', 'journal'].includes(p.page)) {
              navigateTo(p.page as NavKey, {
                workSessionId: p.workSessionId,
                browserRequest: p.browserRequest,
                notebookId: p.notebookId,
                notebookCharacter: (p.notebookCharacter as CharacterId) || (CHARACTER_IDS[0] ?? ''),
                diaryId: p.diaryId,
                diaryCharacter: (p.diaryCharacter as CharacterId) || (CHARACTER_IDS[0] ?? ''),
              });
              if (p.requestId) void emit('memory:navigation-accepted', { requestId: p.requestId });
            }
          },
        );
        if (cancelled) {
          stop();
        } else {
          unlisten = stop;
        }
      } catch {
        /* ignore */
      }
    })();
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  const clearPageParams = () => {
    setPageParams({});
  };

  const coverLabel = t(NAV_ITEMS.find(item => item.key === activeNav)?.labelKey ?? 'mind_inspector.nav_memory');

  // 窗口控制（封面条右侧按钮）：本组件仅用于 MemoryWindow，操作当前窗口
  const minimizeWindow = useCallback(async () => {
    try {
      await getCurrentWindow().minimize();
    } catch {
      /* ignore */
    }
  }, []);

  const closeWindow = useCallback(async () => {
    try {
      await getCurrentWindow().close();
    } catch {
      /* ignore */
    }
  }, []);

  // 3D 公寓入口：独立全屏窗口，与主窗口快捷键走同一入口、复用同一实例。
  //
  // 心智观察器是全屏置顶窗口，房间窗口不是——它只要还在屏上，房间就会被整个
  // 压在下面，首屏 loading 层一帧都露不出来。所以这里不是隐藏而是直接关掉本
  // 窗口，退出公寓后也不再恢复。
  //
  // openRoomWindow 内部保证「关闭自己是最后一步」：本窗口销毁后，这个 JS 上下文
  // 里未返回的 IPC 会全部丢失，顺序反了房间窗口就再也 show 不出来。
  const openApartment = useCallback(() => {
    void openRoomWindow(t('room.title', { defaultValue: '公寓' }), {
      closeInspector: true,
    });
  }, [t]);
  const [apartmentEnabled, setApartmentEnabled] = useState(false);
  useEffect(() => {
    let cancelled = false;
    const refresh = () => {
      void invoke<{ enabled: boolean }>('apartment_plugin_status')
        .then((status) => { if (!cancelled) setApartmentEnabled(status.enabled); })
        .catch(() => { if (!cancelled) setApartmentEnabled(false); });
    };
    refresh();
    let unlisten: (() => void) | undefined;
    void listen('apartment:status-changed', refresh).then((dispose) => {
      if (cancelled) dispose(); else unlisten = dispose;
    });
    return () => { cancelled = true; unlisten?.(); };
  }, []);

  // 页面可注入共享标题行工具栏（切换页面时自动清空）
  const [headerExtra, setHeaderExtra] = useState<React.ReactNode>(null);
  useEffect(() => {
    setHeaderExtra(null);
  }, [activeNav]);

  const navContext = useMemo(
    () => ({
      navigateTo,
      activePage: activeNav,
      pageParams,
      clearPageParams,
      headerExtra,
      setHeaderExtra,
    }),
    [activeNav, pageParams, headerExtra],
  );

  const renderTransientPage = (): React.ReactNode => {
    switch (activeNav) {
      case 'diary': return <DiaryPage />;
      case 'planner': return <PlannerPage />;
      case 'code':
      case 'notebook':
        return null;
      default: return <MemoryPage initialLayer={pageParams.sub === 'profile' ? 'profile' : 'facts'} />;
    }
  };

  const formattedDateSeal = useMemo(() => {
    const locale = i18n.language || undefined;
    try {
      return new Date().toLocaleDateString(locale, { month: '2-digit', day: '2-digit' });
    } catch {
      return new Date().toLocaleDateString('zh-CN', { month: '2-digit', day: '2-digit' });
    }
  }, [i18n.language, todayTick]);

  return (
    <NavigationProvider value={navContext}>
      <div
        className={`codex-theme mind-inspector-root mind-scrapbook-window${isWorkPage ? ' is-work-page' : ' is-claude'}`}
        data-nav-revealed={navOpen ? 'true' : 'false'}
      >
        {/* 手账本封面条（全局标题 + 窗口拖拽区 + 最小化/关闭按钮） */}
        <header className="mind-sb-cover">
          <button ref={navToggleRef} type="button" className="mind-sb-menu-btn" aria-label={t('workbench.navigation')} title={t('workbench.navigation')} aria-controls="mind-page-navigation" aria-expanded={navOpen} onClick={() => { setNavRevealed(false); setNavPinned((open) => !open); }}><Menu size={17} /></button>
          <div className="mind-sb-cover-title">
            <span className="mind-cover-context">{t('workbench.inspector')}</span>
            <strong key={activeNav} className="mind-cover-page">{coverLabel}</strong>
          </div>
          <div className="mind-sb-cover-extra">
            {headerExtra}
            {apartmentEnabled && <button
              type="button"
              onClick={openApartment}
              title={t('mind_inspector.action_apartment')}
              className="mind-sb-cover-apartment"
            >
              <House size={14} strokeWidth={2.1} />
              <span>{t('mind_inspector.action_apartment')}</span>
            </button>}
            <span className="mind-sb-cover-seal">
              {formattedDateSeal}
            </span>
            <div className="mind-sb-cover-actions">
              <button
                type="button"
                onClick={() => void minimizeWindow()}
                title={t('common.minimize')}
                aria-label={t('common.minimize')}
                className="mind-sb-cover-btn"
              >
                <svg width="11" height="11" viewBox="0 0 12 12" fill="none" aria-hidden="true">
                  <path
                    d="M2.5 6H9.5"
                    stroke="currentColor"
                    strokeWidth="1.5"
                    strokeLinecap="round"
                  />
                </svg>
              </button>
              <button
                type="button"
                onClick={() => void closeWindow()}
                title={t('common.close')}
                aria-label={t('common.close')}
                className="mind-sb-cover-btn close"
              >
                <svg width="11" height="11" viewBox="0 0 12 12" fill="none" aria-hidden="true">
                  <path
                    d="M3.5 3.5L8.5 8.5M8.5 3.5L3.5 8.5"
                    stroke="currentColor"
                    strokeWidth="1.5"
                    strokeLinecap="round"
                  />
                </svg>
              </button>
            </div>
          </div>
        </header>

        {/* 左侧贴纸导航栏 */}
        <div className="mind-sb-body">
          <div
            ref={navRef}
            className={`mind-nav-dock${navOpen ? ' is-revealed' : ''}`}
            onMouseEnter={() => setNavRevealed(true)}
            onMouseLeave={() => setNavRevealed(false)}
            onFocusCapture={() => setNavRevealed(true)}
            onBlurCapture={(event) => {
              const next = event.relatedTarget;
              if (!(next instanceof Node) || !event.currentTarget.contains(next)) {
                setNavRevealed(false);
              }
            }}
          >
            <div className="mind-nav-hotspot" aria-hidden="true" />
            <aside id="mind-page-navigation" className="mind-nav-rail" aria-label={t('workbench.navigation')}>
              <div ref={dockCardRef} className="mind-nav-card has-spring-glider">
                <span ref={dockGliderRef} className="mind-nav-glider" aria-hidden="true">
                  <span ref={dockBarRef} className="mind-nav-glider-bar" />
                </span>
                {NAV_ITEMS.map((item) => (
                  <NavButton
                    key={item.key}
                    item={item}
                    active={item.key === activeNav}
                    onClick={() => { navigateTo(item.key); setNavPinned(false); setNavRevealed(false); }}
                  />
                ))}
              </div>
            </aside>
          </div>

          {/* 右侧内容区 */}
          <main
            className={`mind-main${isWorkPage ? ' is-work-page' : ''}`}
          >
            {/* 保活页：工作台（保留终端 ConPTY 与浏览器面板状态） */}
            {(keepAliveVisited.code || activeNav === 'code') && (
              <div
                className="mind-page-content"
                style={{ display: activeNav === 'code' ? undefined : 'none' }}
                aria-hidden={activeNav !== 'code'}
              >
                <PageErrorBoundary key="code">
                  <CodeAgentPage />
                </PageErrorBoundary>
              </div>
            )}
            {/* 保活页：笔记本（保留未保存编辑与阅读状态） */}
            {(keepAliveVisited.notebook || activeNav === 'notebook') && (
              <div
                data-record-page="notebook"
                className="mind-page-content record-workspace record-scope claude-theme"
                style={{ display: activeNav === 'notebook' ? undefined : 'none' }}
                aria-hidden={activeNav !== 'notebook'}
              >
                <PageErrorBoundary key="notebook">
                  <NotebookPage />
                </PageErrorBoundary>
              </div>
            )}
            {/* 其余记录页按需挂载 */}
            {activeNav !== 'code' && activeNav !== 'notebook' && (
              <div
                key={activeNav}
                data-record-page={activeNav}
                className="mind-page-content record-workspace record-scope claude-theme"
              >
                <PageErrorBoundary key={activeNav}>
                  {renderTransientPage()}
                </PageErrorBoundary>
              </div>
            )}
          </main>
        </div>

      </div>
    </NavigationProvider>
  );
};

export default MindInspector;
