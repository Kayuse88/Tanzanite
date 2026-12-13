<script lang="ts">
  import {
    siSvelte,
    siRust,
    siNodedotjs,
    siPython,
    siPostgresql,
    siRedis,
    siRabbitmq,
    siDocker,
    siJavascript,
    siBun
  } from 'simple-icons';
  import { Container, SquareTerminal, ListChecks } from '@lucide/svelte';
  import type { Resource } from './types';
  let { resource, size = 19 }: { resource: Resource; size?: number } = $props();

  const icons = [
    [/svelte/, siSvelte, '#ff6038'],
    [/rust|cargo/, siRust, '#efb191'],
    [/node/, siNodedotjs, '#82d475'],
    [/python/, siPython, '#69b7fa'],
    [/postgres/, siPostgresql, '#75aff2'],
    [/redis/, siRedis, '#f05452'],
    [/rabbitmq/, siRabbitmq, '#ff8037'],
    [/docker/, siDocker, '#56a9ff'],
    [/javascript/, siJavascript, '#ffd851'],
    [/\bbun\b/, siBun, '#f2d8c0']
  ] as const;
  let match = $derived(icons.find(([test]) => test.test((resource.command || resource.name).toLowerCase())));
  let Fallback = $derived(
    resource.kind === 'container' ? Container : resource.kind === 'task' ? ListChecks : SquareTerminal
  );
</script>

{#if match}
  <svg width={size} height={size} viewBox="0 0 24 24" fill={match[2]} aria-hidden="true"
    ><path d={match[1].path} /></svg
  >
{:else}
  <Fallback {size} color="var(--accent)" />
{/if}
