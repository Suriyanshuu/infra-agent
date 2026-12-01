import { useEffect, useRef, useState } from 'react';
import type { MouseEvent } from 'react';
import { flushSync } from 'react-dom';

function applyTheme(dark: boolean) {
  const theme = dark ? 'dark' : 'light';
  document.documentElement.dataset.theme = theme;
  document.querySelector('meta[name="theme-color"]')?.setAttribute('content', dark ? '#000000' : '#ffffff');
}

export default function ThemeToggle() {
  const [dark, setDark] = useState(document.documentElement.dataset.theme === 'dark');
  const desiredDark = useRef(dark);
  const activeTransition = useRef<ViewTransition | null>(null);
  useEffect(() => {
    const system = window.matchMedia('(prefers-color-scheme: dark)');
    const update = () => {
      if (document.documentElement.dataset.themePreference !== 'system') return;
      applyTheme(system.matches);
      desiredDark.current = system.matches;
      setDark(system.matches);
    };
    update();
    system.addEventListener('change', update);
    return () => system.removeEventListener('change', update);
  }, []);
  function toggle(event: MouseEvent<HTMLButtonElement>) {
    const next = !desiredDark.current;
    desiredDark.current = next;
    const theme = next ? 'dark' : 'light';
    document.documentElement.dataset.themePreference = theme;
    try { localStorage.setItem('infra-theme', theme); } catch { /* The choice still applies when storage is unavailable. */ }
    activeTransition.current?.skipTransition();
    const update = () => {
      if (desiredDark.current !== next) return;
      flushSync(() => { applyTheme(next); setDark(next); });
    };
    if (!document.startViewTransition || window.matchMedia('(prefers-reduced-motion: reduce)').matches) {
      update();
      return;
    }
    const { left, top, width, height } = event.currentTarget.getBoundingClientRect();
    const x = left + width / 2, y = top + height / 2;
    const root = document.documentElement;
    root.style.setProperty('--theme-origin', `${x}px ${y}px`);
    root.style.setProperty('--theme-radius', `${Math.hypot(Math.max(x, innerWidth - x), Math.max(y, innerHeight - y))}px`);
    root.dataset.themeTransition = '';
    const transition = document.startViewTransition(update);
    activeTransition.current = transition;
    void transition.ready.catch(() => { /* Interrupted or hidden pages still apply the theme. */ });
    void transition.finished.catch(() => {}).then(() => {
      if (activeTransition.current !== transition) return;
      activeTransition.current = null;
      delete root.dataset.themeTransition;
      root.style.removeProperty('--theme-origin');
      root.style.removeProperty('--theme-radius');
    });
  }
  return <button className="theme-toggle" role="switch" aria-label="Dark mode" aria-checked={dark} title={dark ? 'Switch to light mode' : 'Switch to dark mode'} onClick={toggle}>
    <span className="theme-track" aria-hidden="true">
      <span className="theme-thumb">
        {dark
          ? <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinejoin="round"><path d="M20.5 14A9 9 0 0 1 10 3.5 9 9 0 1 0 20.5 14Z" /></svg>
          : <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round"><circle cx="12" cy="12" r="4" /><path d="M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.5 1.5m11 11L19 19M5 19l1.5-1.5m11-11L19 5" /></svg>}
      </span>
    </span>
  </button>;
}
