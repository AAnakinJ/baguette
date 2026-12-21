import { describe, expect, it } from "vitest";
import { compact, direction, dollars, duration, minutes, moment, money, nextAt, percent, retryKey, shortDay, windowShare, spendRatio } from "./format";
import type { Quote } from "./types";

const eur = { currency: "eur" as const, usd_to_eur: 0.5 };
const usd = { currency: "usd" as const, usd_to_eur: 0.5 };

describe("money", () => {
  it("converts USD list prices to euros", () => {
    expect(money(2, eur, "fr")).toMatch(/1,00\s?€/);
  });
  it("keeps dollars when asked", () => {
    expect(money(2, usd, "en")).toBe("$2.00");
  });
  it("does not show a tiny spending as free", () => {
    expect(money(0.0036, eur, "fr")).toMatch(/0,002\s?€/);
    expect(money(0.0008, usd, "en")).toBe("$0.0008");
    expect(money(0, usd, "en")).toBe("$0.00");
    expect(money(0.012, usd, "en")).toBe("$0.01");
  });
});

describe("percent", () => {
  it("formats a share of the subscription window", () => {
    expect(percent(11.4, "en")).toBe("11%");
    expect(percent(4.25, "en")).toBe("4.3%");
    expect(percent(-3, "en")).toBe("0%");
  });
});

describe("nextAt", () => {
  it("picks today when the time is still ahead, tomorrow otherwise", () => {
    const evening = new Date(2026, 10, 25, 22, 30).getTime();
    expect(new Date(nextAt("07:00", evening)! * 1000)).toEqual(new Date(2026, 10, 26, 7, 0));
    const morning = new Date(2026, 10, 25, 5, 0).getTime();
    expect(new Date(nextAt("7:00", morning)! * 1000)).toEqual(new Date(2026, 10, 25, 7, 0));
  });
  it("rejects nonsense", () => {
    expect(nextAt("25:00")).toBeNull();
    expect(nextAt("")).toBeNull();
  });
});

describe("direction", () => {
  it("is right-to-left for Arabic only", () => {
    expect(direction("ar")).toBe("rtl");
    expect(direction("fr")).toBe("ltr");
  });
});

describe("windowShare", () => {
  const quote = { likely_usd: 2, quota: { low_pct: 10, likely_pct: 20, high_pct: 40, measured: false } } as Quote;
  it("turns dollars into a share of the window for a subscription task", () => {
    expect(windowShare({ mode: "subscription", quote })).toBe(10);
  });
  it("keeps money for an API key, or when the quote has no window", () => {
    expect(windowShare({ mode: "api_key", quote })).toBeNull();
    expect(windowShare({ mode: "subscription", quote: { ...quote, quota: null } })).toBeNull();
    expect(windowShare({ mode: "subscription", quote: null })).toBeNull();
  });
});

describe("duration and minutes", () => {
  const sp = (x: string) => x.replace(/[\u00a0\u202f]/g, " ");
  it("write time units in the user's language", () => {
    expect(sp(duration(7000, "fr"))).toBe("7 s");
    expect(sp(duration(95000, "fr"))).toBe("1 min 35 s");
    expect(sp(duration(7000, "ja"))).toBe("7 秒");
    expect(sp(duration(95000, "ko"))).toBe("1분 35초");
    expect(sp(minutes(20, "fr"))).toBe("20 min");
    expect(sp(minutes(65, "fr"))).toBe("1 h 5 min");
    expect(sp(minutes(60, "fr"))).toBe("1 h");
  });
});

describe("moment", () => {
  it("shows the time today and the day too another day", () => {
    const now = new Date(2026, 11, 7, 18, 0);
    const today = new Date(2026, 11, 7, 23, 10).getTime() / 1000;
    const tomorrow = new Date(2026, 11, 8, 0, 0).getTime() / 1000;
    expect(moment(today, "en", now)).toMatch(/11:10|23:10/);
    expect(moment(today, "en", now)).not.toMatch(/Mon|Tue/);
    expect(moment(tomorrow, "en", now)).toMatch(/^tomorrow /);
    expect(moment(tomorrow, "fr", now)).toMatch(/^demain /);
    expect(moment(new Date(2026, 11, 9, 9, 0).getTime() / 1000, "en", now)).toMatch(/Wed/);
  });
});

describe("shortDay", () => {
  it("shows the time today, the day this year, the full date before", () => {
    const now = new Date(2026, 11, 8, 15, 0);
    const at = (d: Date) => d.getTime() / 1000;
    expect(shortDay(at(new Date(2026, 11, 8, 9, 5)), "en", now)).toMatch(/09:05|9:05/);
    expect(shortDay(at(new Date(2026, 10, 2, 9, 5)), "en", now)).toBe("Nov 2");
    expect(shortDay(at(new Date(2025, 10, 2, 9, 5)), "en", now)).toBe("Nov 2, 2025");
  });
});

describe("compact", () => {
  it("writes big token counts short, in the user's language", () => {
    expect(compact(950, "en")).toBe("950");
    expect(compact(6_187_923_358, "en")).toBe("6.2B");
    expect(compact(12_400, "fr").replace(/\s/g, " ")).toBe("12,4 k");
    expect(dollars(0.4236, "en")).toBe("$0.42");
    expect(dollars(2345.6, "en")).toBe("$2,346");
  });
});

describe("retryKey", () => {
  it("tells a sign-in being renewed from a connection problem", () => {
    expect(retryKey('{"message":"401 {\\"type\\":\\"authentication_error\\"}"}')).toBe("event.retryingSignIn");
    expect(retryKey("529 overloaded_error")).toBe("event.retrying");
    expect(retryKey(undefined)).toBe("event.retrying");
  });
});

describe("spendRatio", () => {
  // A real case: 41 % of the window written next to a bar at 8 % (of the quote's maximum).
  const quote = { likely_usd: 28, high_usd: 51.45, quota: { low_pct: 72, likely_pct: 280, high_pct: 514.5, measured: false } } as never;
  it("is the share of the 5-hour window written next to it", () => {
    const r = spendRatio({ mode: "subscription", quote, cap_check: { status: "ok", effective_cap_usd: null } as never }, 4.1);
    expect(r.ratio).toBeCloseTo(0.41);
    expect(r.cap).toBeNull();
    expect(spendRatio({ mode: "subscription", quote, cap_check: null }, 20).ratio).toBe(1);
  });
  it("is out of the cap, or of the quote's maximum with an API key", () => {
    expect(spendRatio({ mode: "subscription", quote, cap_check: { status: "ok", effective_cap_usd: 10 } as never }, 5).ratio).toBeCloseTo(0.5);
    expect(spendRatio({ mode: "api_key", quote, cap_check: null } as never, 5.145).ratio).toBeCloseTo(0.1);
  });
});
