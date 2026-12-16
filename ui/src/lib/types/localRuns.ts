import type { ReasoningEffort } from './cockpit';

export type RunMode = 'read_only' | 'linked' | 'independent';
export type RunAction = 'pause' | 'resume' | 'stop';
export type RunAgent = { model: string; effort: ReasoningEffort };
export type RunItem = { title: string; steps: string[] };
export interface LocalRunRequest {
  workspace_id: string;
  items: RunItem[];
  mode: RunMode;
  branch_prefix: string;
  allowed: string[];
  checks: string[];
  writer: RunAgent;
  reviewer: RunAgent;
  repairs: number;
  max_sessions: number;
  timeout_minutes: number;
  start_at?: number;
  last_start?: number;
  stop_at?: number;
}
export interface LocalRunPreview {
  digest: string;
  readiness: string | null;
  base: string | null;
  branches: string[];
  max_sessions: number;
  request: LocalRunRequest;
}
export interface LocalRun {
  id: string;
  workspace_id: string;
  mode: RunMode;
  created_at: number;
  start_at: number;
  stop_at: number;
  status: 'scheduled' | 'queued' | 'running' | 'paused' | 'stopped' | 'completed' | 'blocked' | 'missed' | 'uncertain';
  phase: string;
  reason: string;
  sessions: number;
  max_sessions: number;
  items: Array<{
    title: string;
    status: 'waiting' | 'running' | 'verified' | 'blocked' | 'stopped';
    branch: string | null;
    base: string | null;
    head: string | null;
    completed: number;
    total: number;
    summary: string;
    manual_checks: string[];
    checks_passed: number;
    checks_total: number;
    repairs: number;
    reason: string;
  }>;
}
