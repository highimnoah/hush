import { describe, expect, it } from "vitest";

import {
  formToPublicSource,
  newServerId,
  sameServer,
  serverSourcesSignature,
  serverSourceToForm,
  sourceNamespace,
  validateServerSource,
} from "./serverSources";
import type { ServerSource, Settings } from "./types";

const base: ServerSource = {
  id: "comics",
  name: "Comics",
  url: "https://comics.example.com",
  username: "alice",
  salt: "salt",
  enabled: true,
  hasToken: true,
  hasPassword: false,
};

describe("server sources", () => {
  it("generates ids that do not collide with existing sources", () => {
    const first = newServerId([]);
    const second = newServerId([{ id: first }]);
    expect(first).toMatch(/^s[a-z0-9]{8}$/);
    expect(second).not.toBe(first);
  });

  it("derives the form auth mode from stored presence flags", () => {
    expect(serverSourceToForm(base).authMode).toBe("token");
    expect(
      serverSourceToForm({ ...base, hasToken: false, hasPassword: true })
        .authMode,
    ).toBe("password");
  });

  it("keeps blank credentials and clears the unused auth type", () => {
    const form = serverSourceToForm(base);
    const tokenMode = formToPublicSource({ ...form, token: "" });
    expect(tokenMode.password).toBe("");
    expect(tokenMode.token).toBeUndefined();

    const passwordMode = formToPublicSource({
      ...form,
      authMode: "password",
      password: "",
    });
    expect(passwordMode.token).toBe("");
    expect(passwordMode.password).toBeUndefined();

    const newPassword = formToPublicSource({
      ...form,
      authMode: "password",
      password: "secret",
    });
    expect(newPassword.password).toBe("secret");
  });

  it("validates URLs, usernames, and credentials", () => {
    expect(validateServerSource({ ...base, authMode: "token", token: "" , password: "" })).toBeNull();
    expect(
      validateServerSource({ ...base, authMode: "token", token: "", hasToken: false, salt: "" }),
    ).toContain("API token");
    expect(
      validateServerSource({ ...base, authMode: "password", hasPassword: false, password: "" }),
    ).toContain("password");
    expect(validateServerSource({ ...base, authMode: "token", url: "not-a-url" })).toContain(
      "complete server URL",
    );
    expect(
      validateServerSource({ ...base, authMode: "token", url: "ftp://example.com" }),
    ).toContain("http");
    expect(
      validateServerSource({
        ...base,
        authMode: "token",
        url: "https://user:pass@example.com",
      }),
    ).toContain("credentials in the URL");
    expect(validateServerSource({ ...base, authMode: "token", username: " " })).toContain(
      "username",
    );
  });

  it("reads the server namespace from namespaced item ids", () => {
    expect(sourceNamespace("raw-id")).toBeNull();
    expect(sourceNamespace("@hush/comics/raw-id")).toBe("comics");
    expect(sourceNamespace("@hush/comics/a/b/c")).toBe("comics");
    expect(sourceNamespace("@hush//odd")).toBeNull();
    expect(sourceNamespace("not@hush/comics")).toBeNull();

    expect(sameServer("raw", "other-raw")).toBe(true);
    expect(sameServer("@hush/a/x", "@hush/a/y")).toBe(true);
    expect(sameServer("@hush/a/x", "@hush/b/y")).toBe(false);
    expect(sameServer("raw", "@hush/a/y")).toBe(false);
  });

  it("signatures ignore credential values but track the source set", () => {
    const settings: Settings = {
      extraServers: [base],
    } as Settings;
    const same = { ...settings, extraServers: [{ ...base, password: "typed" }] };
    expect(serverSourcesSignature(settings)).toBe(serverSourcesSignature(same));
    const changed = { ...settings, extraServers: [{ ...base, url: "https://other" }] };
    expect(serverSourcesSignature(settings)).not.toBe(serverSourcesSignature(changed));
  });
});
