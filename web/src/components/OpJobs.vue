<script setup lang="ts">
// 侧栏里转入后台的批量操作：显示进度，点开可看详情、停止。
import { computed, ref } from "vue";
import { useI18n } from "vue-i18n";
import Icon from "./Icon.vue";
import OpRunning from "./OpRunning.vue";
import { backgroundJobs, dismissJob, type OpJob } from "../lib/ops";
import { num } from "../lib/format";

const { t } = useI18n();
const openId = ref<string | null>(null);
const open = computed(() => backgroundJobs.value.find((j) => j.id === openId.value));

function status(j: OpJob) {
  const p = j.progress;
  if (p.finished) return t(p.cancelled ? "ops.stoppedShort" : p.incomplete ? "ops.incompleteShort" : "ops.failedShort", { n: num(p.failed) });
  if (j.stopping) return t("ops.stopping");
  if (p.listing && !p.done && !p.failed) return t("ops.found", { n: num(p.total) });
  if (p.listing) return `${num(p.done + p.failed)} / ${num(p.total)}+`;
  return `${num(p.done + p.failed)} / ${num(p.total)}`;
}
function close(j: OpJob) {
  openId.value = null;
  if (j.progress.finished) dismissJob(j.id);
}
</script>

<template>
  <div v-if="backgroundJobs.length" class="jobs">
    <button v-for="j in backgroundJobs" :key="j.id" class="job" @click="openId = j.id">
      <span class="head"><Icon :name="j.progress.finished ? 'alert' : 'clock'" :size="13" /><span class="ellipsis">{{ j.title }}</span></span>
      <span class="ellipsis muted">{{ j.bucket }}</span>
      <span class="num muted">{{ status(j) }}</span>
      <span v-if="!j.progress.finished" class="bar"><i :style="{ width: (j.progress.total && !j.progress.listing ? Math.max(1, ((j.progress.done + j.progress.failed) / j.progress.total) * 100) : 1) + '%' }" /></span>
    </button>
    <OpRunning v-if="open" :job="open" @close="close(open)" />
  </div>
</template>

<style scoped>
.jobs { display: flex; flex-direction: column; gap: 6px; margin: 10px 8px 0; }
.job { display: flex; flex-direction: column; gap: 4px; padding: 10px; border-radius: 8px; background: var(--surface); border: 1px solid var(--line); font-size: 12px; text-align: left; color: var(--text); cursor: pointer; min-width: 0; }
.job:hover { border-color: var(--line-strong); }
.head { display: flex; align-items: center; gap: 6px; font-weight: 600; min-width: 0; }
.bar { height: 4px; border-radius: 2px; background: var(--inset); overflow: hidden; }
.bar i { display: block; height: 100%; background: var(--accent); }
@media (max-width: 760px) {
  .jobs { position: fixed; left: 8px; right: 8px; bottom: 72px; margin: 0; z-index: 30; }
}
</style>
