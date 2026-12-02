/** Sihirbaz zamanlaması; testler kısaltır. */
export const setupTiming = {
  /** Trakt cihaz kodu onayı yoklaması (ILK-ACILIS §6.2: ~5 sn). */
  traktPollMs: 5000,
  /** `finish` sonrası yeni çekirdeğin hazır olduğunu yoklama aralığı ve elle geçiş düğmesinin çıkacağı süre. */
  readyPollMs: 1500,
  manualAfterMs: 20_000,
};
