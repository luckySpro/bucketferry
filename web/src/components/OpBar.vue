<script setup lang="ts">
// 批量操作的进度条。总数未知时来回滑动；总数已知时显示真实进度，并有光带持续扫过，
// 几千万个文件时百分比几乎不变，也能看出仍在进行。
import { computed } from "vue";
import type { OpProgress } from "../lib/api";

const props = defineProps<{ p: OpProgress }>();
const running = computed(() => !props.p.finished);
const wait = computed(() => running.value && (props.p.listing || !props.p.total));
const pct = computed(() => (props.p.total && !props.p.listing ? ((props.p.done + props.p.failed) / props.p.total) * 100 : 0));
</script>

<template>
  <span class="bar" :class="{ running, wait }" role="progressbar" aria-valuemin="0" aria-valuemax="100" :aria-valuenow="wait ? undefined : Math.round(pct)">
    <i v-if="!wait" class="fill" :style="{ width: pct + '%' }" />
    <i v-if="running" class="move" />
  </span>
</template>

<style scoped>
.bar { position: relative; display: block; height: 6px; border-radius: 3px; background: var(--inset); overflow: hidden; }
.fill { position: absolute; inset: 0 auto 0 0; border-radius: inherit; background: var(--accent); transition: width .2s; }
.move { position: absolute; inset: 0 auto 0 0; width: 35%; border-radius: inherit; animation: op-slide 1.6s linear infinite; }
.wait .move { background: var(--accent); }
.running:not(.wait) .move { background: linear-gradient(90deg, transparent, color-mix(in srgb, var(--accent) 55%, transparent), transparent); }
@keyframes op-slide { from { transform: translateX(-100%); } to { transform: translateX(290%); } }
/* 系统开启“减弱动态效果”时不滑动，改为缓慢明暗变化，仍能看出在进行 */
@media (prefers-reduced-motion: reduce) {
  .move { width: 100%; animation: op-pulse 2s ease-in-out infinite; }
}
@keyframes op-pulse { 0%, 100% { opacity: .2; } 50% { opacity: .7; } }
</style>
