export type LifecycleAction = 'start' | 'stop' | 'restart';
export type ResourceAction = LifecycleAction | { command: string };
export type HealthStatus = 'Checking' | 'Healthy' | 'Degraded' | 'Unhealthy';

export interface Resource {
  name: string;
  kind: string;
  lifetime?: 'Session' | 'Persistent';
  state: string;
  health?: HealthStatus;
  health_message?: string;
  actions: LifecycleAction[];
  commands?: string[];
  executing?: string;
  interactive?: boolean;
  replicas?: Record<string, string>;
  generation?: number;
  pid: number | null;
  endpoints: Record<string, string>;
  endpoint_schemes?: Record<string, string>;
  message: string | null;
  dependencies?: string[];
  command?: string;
}

export interface Session {
  id: string;
  workspace: string;
  pid: number;
  startedAt: number;
  resources: Resource[];
}

export type Attributes = Record<string, string>;
export interface LogRecord {
  time: number;
  service: string;
  severity: string;
  message: string;
  attributes: Attributes;
  traceId?: string;
  spanId?: string;
}
export interface Span {
  traceId: string;
  spanId: string;
  parentSpanId?: string;
  service: string;
  name: string;
  start: number;
  duration: number;
  error: boolean;
  attributes: Attributes;
}
export interface Metric {
  service: string;
  name: string;
  unit: string;
  time: number;
  value: number;
  distribution?: {
    unit: string;
    buckets: { lower: number | null; upper: number | null; count: number }[];
  };
  attributes: Attributes;
}
export interface Telemetry {
  logs: LogRecord[];
  spans: Span[];
  metrics: Metric[];
}
