// The installed skills are checked for newer versions once a day, on their own; the Skills tab
// shows how many have one. The answer is kept per project in the window's storage.
import { useEffect, useState } from "react";
import { api } from "./api";
import type { SkillUpdate } from "./types";

export const DAY_MS = 24 * 3600 * 1000;
const EVENT = "baguette-skill-updates";
const key = (projectId: string | null) => `skills.updates:${projectId ?? "none"}`;

interface Saved {
  at: number;
  list: SkillUpdate[];
}

function read(projectId: string | null): Saved | null {
  try {
    const s = JSON.parse(localStorage.getItem(key(projectId)) ?? "null") as Saved | null;
    return s && typeof s.at === "number" && Array.isArray(s.list) ? s : null;
  } catch {
    return null;
  }
}

/** The newer versions last found (null: never checked here). */
export function savedUpdates(projectId: string | null): SkillUpdate[] | null {
  return read(projectId)?.list ?? null;
}

/** Keeps what was found (`checked`: a new check, the day starts again). The tab's count follows. */
export function saveUpdates(projectId: string | null, list: SkillUpdate[], checked = true) {
  const at = checked ? Date.now() : (read(projectId)?.at ?? Date.now());
  localStorage.setItem(key(projectId), JSON.stringify({ at, list }));
  window.dispatchEvent(new Event(EVENT));
}

/** Asks GitHub when the last check is a day old or more; otherwise the last answer. */
export async function dailyCheck(projectId: string | null, now = Date.now()): Promise<SkillUpdate[]> {
  const s = read(projectId);
  if (s && now - s.at < DAY_MS) return s.list;
  const list = await api.skillsUpdates(projectId);
  saveUpdates(projectId, list);
  return list;
}

/** How many installed skills have a newer version (checked once a day, silently). */
export function useSkillUpdates(projectId: string | null): number {
  const [count, setCount] = useState(() => savedUpdates(projectId)?.length ?? 0);
  useEffect(() => {
    let stale = false;
    setCount(savedUpdates(projectId)?.length ?? 0);
    // A moment after start: the first screens come first.
    const timer = setTimeout(() => {
      dailyCheck(projectId)
        .then((l) => !stale && setCount(l.length))
        .catch(() => undefined);
    }, 4000);
    const changed = () => setCount(savedUpdates(projectId)?.length ?? 0);
    window.addEventListener(EVENT, changed);
    return () => {
      stale = true;
      clearTimeout(timer);
      window.removeEventListener(EVENT, changed);
    };
  }, [projectId]);
  return count;
}
