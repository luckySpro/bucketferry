<script setup lang="ts">
// 上次被打断的删除：确认后继续，或放弃。
import { computed, ref } from "vue";
import { useI18n } from "vue-i18n";
import Modal from "./Modal.vue";
import Icon from "./Icon.vue";
import type { PendingDelete } from "../lib/api";
import { discardPending, resumePending } from "../lib/ops";
import { errText, store, toast } from "../lib/store";
import { date, num } from "../lib/format";

const props = defineProps<{ item: PendingDelete }>();
const emit = defineEmits<{ close: []; resumed: [id: string] }>();
const { t } = useI18n();
const busy = ref(false);
const account = computed(() => store.profiles.find((p) => p.id === props.item.profile)?.name ?? "");

async function act(resume: boolean) {
  if (busy.value) return;
  busy.value = true;
  try {
    if (resume) emit("resumed", (await resumePending(props.item)).id);
    else {
      await discardPending(props.item.id);
      emit("close");
    }
  } catch (e) {
    toast(errText(e), "danger");
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <Modal :title="t('ops.pendingTitle')" :width="500" :locked="busy" @close="emit('close')">
    <div class="meta muted">
      <span>{{ t("ops.pendingAccount") }} {{ account }}</span><span>{{ item.bucket }}</span><span class="num">{{ date(item.started_at * 1000) }}</span>
    </div>
    <div>{{ t("ops.pendingBody", { n: num(item.done) }) }}</div>
    <div class="sel scroll">
      <div v-for="k in item.keys.slice(0, 30)" :key="k" class="row"><Icon :name="k.endsWith('/') ? 'folder' : 'file'" :size="14" /><span class="ellipsis">{{ k }}</span></div>
      <div v-if="item.keys.length > 30" class="muted">… {{ t("common.items", { n: item.keys.length - 30 }) }}</div>
    </div>
    <div class="warnbox"><Icon name="alert" :size="16" /><span>{{ t("ops.pendingWarn") }}</span></div>
    <template #footer>
      <button class="btn ghost" :disabled="busy" @click="act(false)">{{ t("ops.pendingDiscard") }}</button>
      <button class="btn danger solid" :disabled="busy" @click="act(true)">{{ t("ops.pendingResume") }}</button>
    </template>
  </Modal>
</template>

<style scoped>
.meta { display: flex; flex-wrap: wrap; gap: 4px 12px; font-size: 12px; }
.sel { max-height: 140px; border: 1px solid var(--line); border-radius: var(--radius-sm); padding: 6px 10px; display: flex; flex-direction: column; gap: 4px; background: var(--inset); }
.warnbox { display: flex; gap: 8px; padding: 10px 12px; border-radius: var(--radius-sm); background: var(--danger-bg); color: var(--danger); font-size: 12px; }
</style>
