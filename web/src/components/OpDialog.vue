<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import Modal from "./Modal.vue";
import Icon from "./Icon.vue";
import OpRunning from "./OpRunning.vue";
import type { OpKind } from "../lib/api";
import { dismissJob, isClean, startOp, type OpJob } from "../lib/ops";
import { activeProfile, errText, toast } from "../lib/store";
import { isQiniu, storageClasses } from "../lib/providers";
import { baseName } from "../lib/format";

const props = defineProps<{ op: OpKind["kind"]; keys: string[]; bucket: string; prefix: string }>();
const emit = defineEmits<{ close: []; done: []; background: [] }>();
const { t } = useI18n();

const first = props.keys[0] ?? "";
const isDir = first.endsWith("/");
const target = ref(props.prefix);
const newName = ref(baseName(first));
const classes = storageClasses();
const storageClass = ref(classes.includes(1) ? 1 : classes[0]);
const days = ref(1);
const maxDays = isQiniu(activeProfile.value) ? 7 : 365;
const confirmText = ref("");
const job = ref<OpJob | null>(null);
const starting = ref(false);
const dirs = computed(() => props.keys.filter((k) => k.endsWith("/")).length);

const title = computed(() => {
  const n = props.keys.length;
  switch (props.op) {
    case "delete": return t("ops.deleteTitle", { n });
    case "move": return t("ops.moveTitle", { n });
    case "copy": return t("ops.copyTitle", { n });
    case "rename": return t("ops.renameTitle");
    case "change_type": return t("ops.changeTypeTitle", { n });
    default: return t("ops.restoreTitle", { n });
  }
});

// 删除目录属于大范围不可恢复操作：包含目录时要求输入空间名确认
const needTyped = computed(() => props.op === "delete" && dirs.value > 0);
const valid = computed(() => {
  if (props.op === "move" || props.op === "copy") return target.value.trim() !== props.prefix || props.op === "copy";
  if (props.op === "rename") return !!newName.value.trim() && !newName.value.includes("/") && newName.value !== baseName(first);
  if (props.op === "restore") return days.value >= 1 && days.value <= maxDays;
  if (needTyped.value) return confirmText.value.trim() === props.bucket;
  return true;
});

function buildOp(): OpKind {
  const dir = (s: string) => {
    const v = s.trim().replace(/^\/+/, "");
    return v === "" || v.endsWith("/") ? v : v + "/";
  };
  switch (props.op) {
    case "move": return { kind: "move", to_prefix: dir(target.value) };
    case "copy": return { kind: "copy", to_prefix: dir(target.value) };
    case "rename": {
      const parent = first.slice(0, first.length - baseName(first).length - (isDir ? 1 : 0));
      return { kind: "rename", to: parent + newName.value.trim() + (isDir ? "/" : "") };
    }
    case "change_type": return { kind: "change_type", storage_class: storageClass.value };
    case "restore": return { kind: "restore", days: days.value };
    default: return { kind: "delete" };
  }
}

let unmounted = false;
async function run() {
  if (starting.value) return;
  starting.value = true;
  try {
    const j = await startOp({
      title: title.value.replace(/[?？]$/, ""), profile: activeProfile.value!.id, bucket: props.bucket, keys: props.keys, op: buildOp(),
    });
    if (unmounted) j.background = true;
    else job.value = j;
  } catch (e) {
    toast(errText(e), "danger");
  } finally {
    starting.value = false;
  }
}

// 全部成功直接收起；有失败或中途停止时留着结果给用户看
watch(() => job.value && isClean(job.value.progress), (clean) => clean && emit("done"));

function closeRunning() {
  if (job.value?.progress.finished) emit("done");
  else emit("background");
}

// 无论怎么离开这个弹窗，没做完的都交给侧栏继续显示
onUnmounted(() => {
  unmounted = true;
  if (!job.value) return;
  if (job.value.progress.finished) dismissJob(job.value.id);
  else job.value.background = true;
});
</script>

<template>
  <OpRunning v-if="job" :job="job" @close="closeRunning" />
  <Modal v-else :title="title" :width="500" :locked="starting" @close="emit('close')">
    <div v-if="op !== 'rename'" class="sel scroll">
      <div v-for="k in keys.slice(0, 30)" :key="k" class="row"><Icon :name="k.endsWith('/') ? 'folder' : 'file'" :size="14" /><span class="ellipsis">{{ k }}</span></div>
      <div v-if="keys.length > 30" class="muted">… {{ t("common.items", { n: keys.length - 30 }) }}</div>
    </div>

    <template v-if="op === 'delete'">
      <div class="warnbox"><Icon name="alert" :size="16" /><span>{{ t("ops.deleteBody") }}</span></div>
      <div v-if="needTyped" class="field">
        <label>{{ t("ops.typeBucket", { name: bucket }) }}</label>
        <input v-model="confirmText" class="input mono" :placeholder="bucket" />
      </div>
    </template>
    <div v-else-if="op === 'move' || op === 'copy'" class="field">
      <label>{{ t("ops.targetDir") }}</label>
      <input v-model="target" class="input mono" />
      <span class="hint">{{ t("ops.targetHint", { bucket }) }}</span>
    </div>
    <div v-else-if="op === 'rename'" class="field">
      <label>{{ t("ops.newName") }}</label>
      <input v-model="newName" class="input mono" @keydown.enter="valid && run()" />
      <span v-if="isDir" class="hint">{{ t("ops.renameDirHint") }}</span>
    </div>
    <div v-else-if="op === 'change_type'" class="field">
      <label>{{ t("files.type") }}</label>
      <div class="seg wrap">
        <button v-for="c in classes" :key="c" :class="{ on: storageClass === c }" @click="storageClass = c">{{ t(`storage.${c}`) }}</button>
      </div>
    </div>
    <div v-else class="field">
      <label>{{ t("ops.restoreDays") }}</label>
      <input v-model.number="days" class="input" type="number" min="1" :max="maxDays" />
      <span class="hint">{{ t(isQiniu(activeProfile) ? "ops.restoreHint" : "ops.restoreHintCloud") }}</span>
    </div>

    <template #footer>
      <button class="btn ghost" :disabled="starting" @click="emit('close')">{{ t("common.cancel") }}</button>
      <button class="btn primary" :class="{ 'danger solid': op === 'delete' }" :disabled="!valid || starting" @click="run">
        {{ op === "delete" ? t("common.delete") : t("common.confirm") }}
      </button>
    </template>
  </Modal>
</template>

<style scoped>
.sel { max-height: 140px; border: 1px solid var(--line); border-radius: var(--radius-sm); padding: 6px 10px; display: flex; flex-direction: column; gap: 4px; background: var(--inset); }
.warnbox { display: flex; gap: 8px; padding: 10px 12px; border-radius: var(--radius-sm); background: var(--danger-bg); color: var(--danger); font-size: 12px; }
.seg.wrap { flex-wrap: wrap; }
</style>
