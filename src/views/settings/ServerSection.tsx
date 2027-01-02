import { AlertCircle, Check, Plus, Server, Trash2 } from "lucide-react";
import { useRef, useState } from "react";

import { api } from "../../lib/ipc";
import { newServerId, validateServerSource } from "../../lib/serverSources";
import type {
  CredentialsUpdate,
  ServerSourceForm,
  Settings,
  SettingsForm,
} from "../../lib/types";
import ui from "../../styles/ui.module.css";
import styles from "../../styles/settings.module.css";

type TestState = "idle" | "testing" | "ok" | "error";
type InvalidServerField = "url" | "username" | "token" | "salt" | "password";

interface ServerSectionProps {
  form: SettingsForm;
  update: (patch: Partial<SettingsForm>) => void;
  authMode: "token" | "password";
  setAuthMode: (mode: "token" | "password") => void;
}

export function ServerSection({
  form,
  update,
  authMode,
  setAuthMode,
}: ServerSectionProps) {
  const [testState, setTestState] = useState<TestState>("idle");
  const [testMessage, setTestMessage] = useState<string | null>(null);
  const [invalidField, setInvalidField] = useState<InvalidServerField | null>(null);
  const [extraTests, setExtraTests] = useState<
    Record<string, { state: TestState; message: string | null }>
  >({});
  const serverUrlRef = useRef<HTMLInputElement>(null);
  const usernameRef = useRef<HTMLInputElement>(null);
  const tokenRef = useRef<HTMLInputElement>(null);
  const saltRef = useRef<HTMLInputElement>(null);
  const passwordRef = useRef<HTMLInputElement>(null);

  const publicSettings = (): Settings => {
    const { password: _password, token: _token, ...settings } = form;
    if (authMode === "password") {
      settings.salt = "";
    }
    return settings;
  };

  const credentials = (): CredentialsUpdate => {
    if (authMode === "token") {
      return {
        password: "",
        ...(form.token.trim() ? { token: form.token } : {}),
      };
    }
    return {
      token: "",
      ...(form.password ? { password: form.password } : {}),
    };
  };

  const updateServer = (
    id: string,
    patch: Partial<ServerSourceForm>,
  ) =>
    update({
      extraServers: form.extraServers.map((server) =>
        server.id === id ? { ...server, ...patch } : server,
      ),
    });

  const addServer = () => {
    if (form.extraServers.length >= 16) return;
    const server: ServerSourceForm = {
      id: newServerId(form.extraServers),
      name: "",
      url: "",
      username: "",
      salt: "",
      enabled: true,
      hasPassword: false,
      hasToken: false,
      password: "",
      token: "",
      authMode: "token",
    };
    update({ extraServers: [...form.extraServers, server] });
  };

  const removeServer = (id: string) => {
    update({ extraServers: form.extraServers.filter((server) => server.id !== id) });
    setExtraTests((current) => {
      const next = { ...current };
      delete next[id];
      return next;
    });
  };

  const testExtra = async (server: ServerSourceForm) => {
    const error = validateServerSource(server);
    if (error) {
      setExtraTests((current) => ({
        ...current,
        [server.id]: { state: "error", message: error },
      }));
      return;
    }
    setExtraTests((current) => ({
      ...current,
      [server.id]: { state: "testing", message: null },
    }));
    const { authMode: _authMode, password, token, ...source } = server;
    const payload = {
      ...source,
      ...(server.authMode === "password"
        ? { token: "", ...(password ? { password } : {}) }
        : { password: "", ...(token?.trim() ? { token } : {}) }),
    };
    try {
      const info = await api.testServerSource(payload);
      const details = [info.kind, info.version].filter(Boolean).join(" · ");
      setExtraTests((current) => ({
        ...current,
        [server.id]: {
          state: "ok",
          message: details ? `Connected to ${details}` : "Connected successfully",
        },
      }));
    } catch (err) {
      setExtraTests((current) => ({
        ...current,
        [server.id]: { state: "error", message: String(err) },
      }));
    }
  };

  const handleTest = async () => {
    setInvalidField(null);
    const rawUrl = form.serverUrl.trim();
    let parsedUrl: URL;
    try {
      parsedUrl = new URL(rawUrl);
    } catch {
      serverUrlRef.current?.focus();
      setInvalidField("url");
      setTestState("error");
      setTestMessage("Enter a complete server URL, such as https://music.example.com.");
      return;
    }
    if (parsedUrl.protocol !== "https:" && parsedUrl.protocol !== "http:") {
      serverUrlRef.current?.focus();
      setInvalidField("url");
      setTestState("error");
      setTestMessage("Server URL must use http:// or https://.");
      return;
    }
    if (parsedUrl.username || parsedUrl.password) {
      serverUrlRef.current?.focus();
      setInvalidField("url");
      setTestState("error");
      setTestMessage("Do not put credentials in the URL. Enter them in the username and authentication fields.");
      return;
    }
    if (!form.username.trim()) {
      usernameRef.current?.focus();
      setInvalidField("username");
      setTestState("error");
      setTestMessage("Enter the account username for this server.");
      return;
    }
    if (authMode === "token") {
      const tokenMissing = !form.token.trim() && !form.hasToken;
      const saltMissing = !form.salt.trim();
      if (tokenMissing || saltMissing) {
        const field = tokenMissing ? "token" : "salt";
        (tokenMissing ? tokenRef : saltRef).current?.focus();
        setInvalidField(field);
        setTestState("error");
        setTestMessage("Enter an API token and its salt, or switch to password authentication.");
        return;
      }
    } else if (!form.password && !form.hasPassword) {
      passwordRef.current?.focus();
      setInvalidField("password");
      setTestState("error");
      setTestMessage("Enter a password for this server.");
      return;
    }

    setTestState("testing");
    setTestMessage(null);
    try {
      const info = await api.testConnection(publicSettings(), credentials());
      setTestState("ok");
      const details = [info.kind, info.version].filter(Boolean).join(" · ");
      setTestMessage(
        details ? `Connected to ${details}` : "Connected successfully",
      );
    } catch (err) {
      setTestState("error");
      setTestMessage(String(err));
    }
  };

  return (
    <div className={styles.stack}>
      <div className={ui.field}>
        <label className={ui.label} htmlFor="server-url">
          Server URL
        </label>
        <input
          ref={serverUrlRef}
          id="server-url"
          type="url"
          className={ui.input}
          value={form.serverUrl}
          onChange={(event) => {
            update({ serverUrl: event.target.value });
            setInvalidField(null);
            setTestState("idle");
            setTestMessage(null);
          }}
          placeholder="https://music.example.com"
          spellCheck={false}
          autoComplete="url"
          autoCapitalize="none"
          autoCorrect="off"
          aria-invalid={invalidField === "url" ? true : undefined}
          aria-describedby={invalidField === "url" ? "server-url-help server-test-message" : "server-url-help"}
        />
      </div>

      <div className={styles.grid2}>
        <div className={ui.field}>
          <label className={ui.label} htmlFor="username">
            Username
          </label>
          <input
            ref={usernameRef}
            id="username"
            className={ui.input}
            value={form.username}
            onChange={(event) => {
              update({ username: event.target.value });
              setInvalidField(null);
              setTestState("idle");
              setTestMessage(null);
            }}
            aria-invalid={invalidField === "username" ? true : undefined}
            aria-describedby={invalidField === "username" ? "server-test-message" : undefined}
            autoComplete="username"
            spellCheck={false}
          />
        </div>
        <div className={ui.field}>
          <label className={ui.label} htmlFor="server-name">
            Server name (optional)
          </label>
          <input
            id="server-name"
            className={ui.input}
            value={form.serverName}
            onChange={(event) => update({ serverName: event.target.value })}
            spellCheck={false}
          />
        </div>
      </div>

      <div className={ui.field}>
        <span className={ui.label}>Authentication</span>
        <div className={ui.segmented} style={{ width: "fit-content" }} role="group" aria-label="Authentication method">
          <button
            type="button"
            className={`${ui.segment} ${authMode === "token" ? ui.segmentActive : ""}`}
            onClick={() => {
              setAuthMode("token");
              setInvalidField(null);
              setTestState("idle");
              setTestMessage(null);
            }}
            aria-pressed={authMode === "token"}
          >
            API token
          </button>
          <button
            type="button"
            className={`${ui.segment} ${authMode === "password" ? ui.segmentActive : ""}`}
            onClick={() => {
              setAuthMode("password");
              setInvalidField(null);
              setTestState("idle");
              setTestMessage(null);
            }}
            aria-pressed={authMode === "password"}
          >
            Password
          </button>
        </div>
      </div>

      {authMode === "token" ? (
        <div className={styles.grid2}>
          <div className={ui.field}>
            <label className={ui.label} htmlFor="token">
              Token
            </label>
            <input
              ref={tokenRef}
              id="token"
              className={ui.input}
              value={form.token}
              onChange={(event) => {
                update({ token: event.target.value });
                setInvalidField(null);
                setTestState("idle");
                setTestMessage(null);
              }}
              aria-invalid={invalidField === "token" ? true : undefined}
              aria-describedby={invalidField === "token" ? "server-test-message" : undefined}
              placeholder={
                form.hasToken ? "Saved token" : "Token"
              }
              spellCheck={false}
              autoComplete="off"
            />
          </div>
          <div className={ui.field}>
            <label className={ui.label} htmlFor="salt">
              Salt
            </label>
            <input
              ref={saltRef}
              id="salt"
              className={ui.input}
              value={form.salt}
              onChange={(event) => {
                update({ salt: event.target.value });
                setInvalidField(null);
                setTestState("idle");
                setTestMessage(null);
              }}
              aria-invalid={invalidField === "salt" ? true : undefined}
              aria-describedby={invalidField === "salt" ? "server-test-message" : undefined}
              spellCheck={false}
              autoComplete="off"
            />
          </div>
        </div>
      ) : (
        <div className={ui.field}>
          <label className={ui.label} htmlFor="password">
            Password
          </label>
          <input
            ref={passwordRef}
            id="password"
            type="password"
            className={ui.input}
            value={form.password}
            onChange={(event) => {
              update({ password: event.target.value });
              setInvalidField(null);
              setTestState("idle");
              setTestMessage(null);
            }}
            aria-invalid={invalidField === "password" ? true : undefined}
            aria-describedby={invalidField === "password" ? "server-test-message" : undefined}
            placeholder={
              form.hasPassword
                ? "Saved password"
                : "Password"
            }
            autoComplete="current-password"
          />
        </div>
      )}

      <div className={styles.actions}>
        <button
          type="button"
          className={`${ui.button} ${ui.ghost}`}
          onClick={() => void handleTest()}
          disabled={testState === "testing"}
        >
          {testState === "testing" ? "Testing…" : "Test connection"}
        </button>
        {testState === "ok" ? (
          <span className={`${styles.status} ${styles.statusOk}`} role="status" aria-live="polite">
            <Check size={14} />
            {testMessage}
          </span>
        ) : null}
        {testState === "error" ? (
          <span id="server-test-message" className={`${styles.status} ${styles.statusError}`} role="alert">
            <AlertCircle size={14} />
            {testMessage}
          </span>
        ) : null}
      </div>

      <div className={styles.divider} />

      <div className={styles.betaGroup}>
        <div className={styles.betaGroupTitle}>Additional sources</div>
        <div className={styles.rowHint}>
          Merge libraries from other Navidrome or Subsonic servers into one
          collection. Each source keeps its own credentials; disable one to hide
          its library without deleting it.
        </div>

        {form.extraServers.length === 0 ? (
          <div className={ui.hint}>No additional sources.</div>
        ) : null}

        {form.extraServers.map((server) => {
          const test = extraTests[server.id];
          return (
            <div key={server.id} className={styles.sourceCard}>
              <div className={styles.sourceHead}>
                <label className={styles.sourceToggle}>
                  <input
                    type="checkbox"
                    checked={server.enabled}
                    onChange={(event) =>
                      updateServer(server.id, { enabled: event.target.checked })
                    }
                  />
                  <span className={styles.rowLabel}>
                    {server.name.trim() ||
                      server.url.trim() ||
                      "New source"}
                  </span>
                </label>
                <div className={styles.rowActions}>
                  <button
                    type="button"
                    className={`${ui.button} ${ui.ghost}`}
                    onClick={() => void testExtra(server)}
                    disabled={test?.state === "testing"}
                  >
                    {test?.state === "testing" ? "Testing…" : "Test"}
                  </button>
                  <button
                    type="button"
                    className={ui.iconBtn}
                    onClick={() => removeServer(server.id)}
                    aria-label={`Remove ${server.name.trim() || "source"}`}
                  >
                    <Trash2 size={16} />
                  </button>
                </div>
              </div>

              <div className={ui.field}>
                <label className={ui.label} htmlFor={`extra-${server.id}-url`}>
                  Server URL
                </label>
                <input
                  id={`extra-${server.id}-url`}
                  type="url"
                  className={ui.input}
                  value={server.url}
                  onChange={(event) =>
                    updateServer(server.id, { url: event.target.value })
                  }
                  placeholder="https://other.example.com"
                  spellCheck={false}
                  autoComplete="url"
                />
              </div>

              <div className={styles.grid2}>
                <div className={ui.field}>
                  <label className={ui.label} htmlFor={`extra-${server.id}-name`}>
                    Display name (optional)
                  </label>
                  <input
                    id={`extra-${server.id}-name`}
                    className={ui.input}
                    value={server.name}
                    onChange={(event) =>
                      updateServer(server.id, { name: event.target.value })
                    }
                    placeholder="Comics server"
                    spellCheck={false}
                  />
                </div>
                <div className={ui.field}>
                  <label className={ui.label} htmlFor={`extra-${server.id}-user`}>
                    Username
                  </label>
                  <input
                    id={`extra-${server.id}-user`}
                    className={ui.input}
                    value={server.username}
                    onChange={(event) =>
                      updateServer(server.id, { username: event.target.value })
                    }
                    autoComplete="username"
                    spellCheck={false}
                  />
                </div>
              </div>

              <div className={ui.field}>
                <span className={ui.label}>Authentication</span>
                <div
                  className={ui.segmented}
                  style={{ width: "fit-content" }}
                  role="group"
                  aria-label={`Authentication method for ${server.name || "source"}`}
                >
                  <button
                    type="button"
                    className={`${ui.segment} ${server.authMode === "token" ? ui.segmentActive : ""}`}
                    onClick={() => updateServer(server.id, { authMode: "token" })}
                    aria-pressed={server.authMode === "token"}
                  >
                    API token
                  </button>
                  <button
                    type="button"
                    className={`${ui.segment} ${server.authMode === "password" ? ui.segmentActive : ""}`}
                    onClick={() => updateServer(server.id, { authMode: "password" })}
                    aria-pressed={server.authMode === "password"}
                  >
                    Password
                  </button>
                </div>
              </div>

              {server.authMode === "token" ? (
                <div className={styles.grid2}>
                  <div className={ui.field}>
                    <label className={ui.label} htmlFor={`extra-${server.id}-token`}>
                      Token
                    </label>
                    <input
                      id={`extra-${server.id}-token`}
                      className={ui.input}
                      value={server.token ?? ""}
                      onChange={(event) =>
                        updateServer(server.id, { token: event.target.value })
                      }
                      placeholder={server.hasToken ? "Saved token" : "Token"}
                      spellCheck={false}
                      autoComplete="off"
                    />
                  </div>
                  <div className={ui.field}>
                    <label className={ui.label} htmlFor={`extra-${server.id}-salt`}>
                      Salt
                    </label>
                    <input
                      id={`extra-${server.id}-salt`}
                      className={ui.input}
                      value={server.salt}
                      onChange={(event) =>
                        updateServer(server.id, { salt: event.target.value })
                      }
                      spellCheck={false}
                      autoComplete="off"
                    />
                  </div>
                </div>
              ) : (
                <div className={ui.field}>
                  <label className={ui.label} htmlFor={`extra-${server.id}-password`}>
                    Password
                  </label>
                  <input
                    id={`extra-${server.id}-password`}
                    type="password"
                    className={ui.input}
                    value={server.password ?? ""}
                    onChange={(event) =>
                      updateServer(server.id, { password: event.target.value })
                    }
                    placeholder={
                      server.hasPassword ? "Saved password" : "Password"
                    }
                    autoComplete="current-password"
                  />
                </div>
              )}

              {test?.state === "ok" ? (
                <span className={`${styles.status} ${styles.statusOk}`} role="status">
                  <Check size={14} />
                  {test.message}
                </span>
              ) : null}
              {test?.state === "error" ? (
                <span className={`${styles.status} ${styles.statusError}`} role="alert">
                  <AlertCircle size={14} />
                  {test.message}
                </span>
              ) : null}
            </div>
          );
        })}

        <div className={styles.actions}>
          <button
            type="button"
            className={`${ui.button} ${ui.ghost}`}
            onClick={addServer}
            disabled={form.extraServers.length >= 16}
          >
            <Plus size={15} />
            Add source
          </button>
        </div>
      </div>
    </div>
  );
}

export function ServerIcon() {
  return <Server size={18} />;
}
