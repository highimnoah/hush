import type {
  ServerSource,
  ServerSourceForm,
  Settings,
} from "./types";

/** Create a short, URL-safe id for a newly added source. */
export function newServerId(existing: Array<{ id: string }> = []): string {
  const used = new Set(existing.map((server) => server.id));
  for (let attempt = 0; attempt < 100; attempt += 1) {
    const raw =
      typeof crypto !== "undefined" && "randomUUID" in crypto
        ? crypto.randomUUID().replace(/-/g, "")
        : Math.random().toString(36).slice(2) + Date.now().toString(36);
    const id = `s${raw.slice(0, 8).toLowerCase()}`;
    if (!used.has(id)) return id;
  }
  return `s${Date.now().toString(36)}`;
}

export function serverSourceToForm(source: ServerSource): ServerSourceForm {
  return {
    ...source,
    password: "",
    token: "",
    authMode: source.hasToken ? "token" : "password",
  };
}

/**
 * Build the payload for one additional source. Blank credential fields keep
 * the stored value; switching auth mode clears the other credential type.
 */
export function formToPublicSource(form: ServerSourceForm): ServerSource {
  const { authMode, password, token, ...source } = form;
  const next: ServerSource = { ...source };
  if (authMode === "token") {
    next.password = "";
    if (token) next.token = token;
  } else {
    next.token = "";
    if (password) next.password = password;
  }
  return next;
}

export interface ServerSourceValidationInput {
  url: string;
  username: string;
  salt: string;
  authMode?: "token" | "password";
  token?: string | null;
  password?: string | null;
  hasToken?: boolean;
  hasPassword?: boolean;
}

export function validateServerSource(
  source: ServerSourceValidationInput,
): string | null {
  const url = source.url.trim();
  if (!url) return "Enter the server URL.";
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return "Enter a complete server URL, such as https://music.example.com.";
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    return "Server URL must use http:// or https://.";
  }
  if (parsed.username || parsed.password) {
    return "Do not put credentials in the URL.";
  }
  if (!source.username.trim()) return "Enter the username for this server.";
  if (source.authMode === "token") {
    const hasToken = Boolean(source.token?.trim()) || Boolean(source.hasToken);
    const hasSalt = Boolean(source.salt.trim());
    if (!hasToken || !hasSalt) {
      return "Enter an API token and its salt, or switch to password authentication.";
    }
  } else if (!source.password && !source.hasPassword) {
    return "Enter a password for this server.";
  }
  return null;
}

/** Compare the source set without credential values. */
export function serverSourcesSignature(settings: Settings): string {
  return JSON.stringify(
    (settings.extraServers ?? []).map((server) => ({
      id: server.id,
      url: server.url.trim().replace(/\/+$/, ""),
      username: server.username.trim(),
      enabled: server.enabled,
      salt: server.salt,
      hasPassword: Boolean(server.hasPassword),
      hasToken: Boolean(server.hasToken),
    })),
  );
}

/** Prefix that namespaces item ids belonging to an additional server. */
const NAMESPACE_PREFIX = "@hush/";

/**
 * Server namespace encoded in an item id, or `null` for the primary server.
 * Mirrors the Rust `split_server_namespace` helper.
 */
export function sourceNamespace(id: string): string | null {
  if (!id.startsWith(NAMESPACE_PREFIX)) return null;
  const rest = id.slice(NAMESPACE_PREFIX.length);
  const slash = rest.indexOf("/");
  if (slash <= 0) return null;
  return rest.slice(0, slash);
}

/**
 * Whether two item ids belong to the same music server. A playlist can only
 * hold tracks from the server that owns it, so this decides which playlists an
 * "add to playlist" action may offer.
 */
export function sameServer(left: string, right: string): boolean {
  return sourceNamespace(left) === sourceNamespace(right);
}
