import { invoke } from '@tauri-apps/api/core';

const INTERVAL = 15 * 60 * 1000;

export class DesktopUpdates {
  available = $state<string | null>(null);
  checking = $state(false);
  installing = $state(false);
  private lastCheck = -Infinity;
  private failed = false;

  constructor(private readonly latest = () => invoke<string | null>('check_update')) {}

  async check() {
    if (this.checking || this.installing) return;
    this.lastCheck = Date.now();
    this.checking = true;
    try {
      // Only a successful response can clear a previously verified release.
      this.available = await this.latest();
      this.failed = false;
    } catch (error) {
      this.failed = true;
      throw error;
    } finally {
      this.checking = false;
    }
  }

  watch() {
    const refresh = () => {
      if (document.hidden || Date.now() - this.lastCheck < INTERVAL) return;
      // Background failures stay quiet. Manual checks in Settings report errors.
      void this.check().catch(() => {});
    };
    const reconnect = () => {
      if (this.failed) this.lastCheck = -Infinity;
      refresh();
    };
    refresh();
    const timer = window.setInterval(refresh, 60_000);
    document.addEventListener('visibilitychange', refresh);
    window.addEventListener('focus', refresh);
    window.addEventListener('online', reconnect);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener('visibilitychange', refresh);
      window.removeEventListener('focus', refresh);
      window.removeEventListener('online', reconnect);
    };
  }
}

export const updates = new DesktopUpdates();
