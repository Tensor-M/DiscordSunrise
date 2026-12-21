export interface DevEntry {
  name: string;
  id: bigint;
}

export const Devs: Record<string, DevEntry> = {
  sunrise: { name: "Sunrise", id: 100000000000000001n },
  compat: { name: "Compat", id: 100000000000000002n },
  community: { name: "Community", id: 100000000000000003n },
};

export function makeDev(name: string, id: bigint | string): DevEntry {
  return { name, id: typeof id === "bigint" ? id : BigInt(id) };
}
