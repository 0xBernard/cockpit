export type RefreshMode = 'visible' | 'active' | 'manual';

export function dueMode(now: number, lastActivity: number, lastRefresh: number,
  visible: boolean, usageOpen: boolean): RefreshMode | undefined {
  if (!visible || now - lastActivity >= 300_000) return;
  if (now - lastRefresh < (usageOpen ? 60_000 : 300_000)) return;
  return usageOpen ? 'visible' : 'active';
}

// The timer only checks the local clock. Each daemon applies its own freshness
// and Retry-After checks, independently of client wall clocks.
export function watchUsage(open: () => boolean, refresh: (mode: RefreshMode) => void) {
  let lastActivity = Date.now();
  let lastRefresh = -Infinity;
  const check = () => {
    const now = Date.now();
    const mode = dueMode(now, lastActivity, lastRefresh,
      document.visibilityState === 'visible' && navigator.onLine !== false, open());
    if (mode) {
      lastRefresh = now;
      refresh(mode);
    }
  };
  const activity = () => {
    const now = Date.now();
    const stale = now - lastActivity >= 300_000;
    lastActivity = now;
    if (stale) check();
  };
  const resume = () => {
    if (document.visibilityState === 'visible') {
      lastActivity = Date.now();
      check();
    }
  };
  const events = ['pointerdown', 'pointermove', 'keydown', 'wheel'];
  for (const name of events) window.addEventListener(name, activity, { passive: true });
  document.addEventListener('visibilitychange', resume);
  window.addEventListener('online', check);
  const timer = setInterval(check, 5000);
  check();
  return {
    mark: () => { lastRefresh = Date.now(); },
    check,
    stop: () => {
      clearInterval(timer);
      for (const name of events) window.removeEventListener(name, activity);
      document.removeEventListener('visibilitychange', resume);
      window.removeEventListener('online', check);
    }
  };
}
