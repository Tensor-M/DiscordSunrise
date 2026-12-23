import type { MediaState, RawMedia } from "@sunrise/sdk";

export interface MediaCommand {
  app: string;
  command: string;
  value?: number;
}

export function createMockMedia() {
  let nextId = 1;
  let state: MediaState | null = null;
  const watches = new Map<number, () => void>();
  const heard: number[] = [];
  const commands: MediaCommand[] = [];
  const raw: RawMedia = {
    current: () => state && JSON.stringify(state),
    watch: (_app, run) => {
      watches.set(nextId, run);
      return nextId++;
    },
    heard: (id) => void heard.push(id),
    unwatch: (id) => void watches.delete(id),
    control: (app, command, value) =>
      void commands.push(value === undefined ? { app, command } : { app, command, value }),
  };
  return {
    raw,
    commands,
    heard,
    get watching() {
      return watches.size;
    },
    report(next: MediaState | null) {
      state = next;
      for (const run of [...watches.values()]) run();
    },
  };
}
