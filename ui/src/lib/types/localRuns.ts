import type { ReasoningEffort } from './cockpit';

export type RunMode = 'read_only' | 'linked' | 'independent';
export type RunAction = 'pause' | 'resume' | 'stop';
export type RunItem = { title: string; steps: string[] };
export interface LocalRunRequest {
  external_task_id?: string;
  workspace_id: string;
  workflow_id: string;
  workflow_scope: 'workspace' | 'global';
  provider_id?: string | null;
  model_id?: string | null;
  reasoning_effort?: ReasoningEffort | null;
  items: RunItem[];
  mode: RunMode;
  branch_prefix: string;
  allowed: string[];
  isolate_guarded_failure?: boolean;
  min_free_bytes?: number;
  timeout_minutes: number;
  start_at?: number | null;
  last_start?: number | null;
  stop_at?: number | null;
}
export interface LocalRunPreview {
  digest: string;
  readiness: string | null;
  permission_notes?: string[];
  base: string | null;
  branches: string[];
  workflow_title: string;
  gate_count: number;
  check_count: number;
  step_count: number;
  provider_id: string;
  model_id: string;
  commands: string[];
  models: Array<{ step_id: string; title: string; provider_id: string; model_id: string }>;
  request: LocalRunRequest;
}
export interface LocalRun {
  external_task_id?: string;
  id: string;
  workspace_id: string;
  mode: RunMode;
  created_at: number;
  start_at: number;
  stop_at: number;
  status: 'scheduled' | 'queued' | 'running' | 'paused' | 'stopped' | 'completed' | 'blocked' | 'missed' | 'uncertain' | 'unavailable';
  isolated_failure?: 'upstream' | 'rate_limited' | 'quota' | 'auth' | 'model_not_found' | 'context_length_exceeded' | 'turn_failed' | 'tool_limit' | 'review_limit';
  phase: string;
  reason: string;
  workflow_id: string;
  workflow_title: string;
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
    workflow_run_id: string | null;
    reason: string;
  }>;
}
