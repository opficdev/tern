// Upstream reads its settings file with `decodeSettingsFile`, which it does
// not export. Both ways the bridge loads upstream's code (`dev.mjs` from
// source, `pack.config.ts` packed) append this export to that module, so
// `settingsCheck.ts` decodes a file exactly as upstream's server does.
export const SETTINGS_MODULE = "apps/server/src/serverSettings.ts";
export const SETTINGS_EXPORT = "export { decodeSettingsFile as ternDecodeSettingsFile };";
