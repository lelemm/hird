// Provider kinds and instances (docs/04-providers.md#kinds-instances-backends).
//
// A kind is registered once by its package (`registerKind`). Instances are configured on the
// target and stored under the hirdd home in `instances.json`; every kind whose factory says
// so also has an implicit default instance. The registry owns each instance's provider
// object and its descriptor, whose `revision` only ever increases.

import * as fs from "node:fs";
import * as path from "node:path";
import type {
  Capability,
  ModelInfo,
  ProviderDescriptor,
  ProviderInstanceAddParams,
  ProviderInstanceConfig,
  ProviderInstanceUpdateParams,
} from "../protocol/generated/types.js";
import { canonical } from "../protocol/json.js";
import { RpcError } from "../protocol/rpc.js";
import { ensureDir, randomId, syncDirectory } from "../util/fsx.js";
import { Generation } from "../util/generation.js";
import { Persistence } from "../util/persist.js";
import { recoveryJson, recoveryObject, RecoveryError } from "../util/recovery.js";
import { hasModelBestUse, ModelBestUses, modelUseId } from "./model-best-use.js";
import type { StoreToolImage } from "./tool-images.js";
import type { HarnessHome, HarnessProvider, MeshHooks, ProbeResult, ProviderEvent, ProviderFactory } from "./types.js";

export interface Instance {
  config: ProviderInstanceConfig;
  provider: HarnessProvider | null;
  descriptor: ProviderDescriptor;
  /** The harness catalog before applying instance settings. */
  catalog: ModelInfo[];
  /** Ends calls through the adapter and unsubscribes from its events. */
  off?: () => void;
}

/** A provider observation keeps the adapter and store that produced it. */
export interface ProviderEventBinding {
  readonly instance: Instance | undefined;
  readonly store: string | null;
}

type EventListener = (instance: string, event: ProviderEvent, binding: ProviderEventBinding) => void;

interface InstancesFile {
  instances: ProviderInstanceConfig[];
  revisions?: Record<string, number>;
}

export function implicitId(kind: string): string {
  return `pi_${kind}`;
}

function kindDisplayName(kind: string): string {
  return kind.length > 0 ? kind[0]!.toUpperCase() + kind.slice(1) : kind;
}

function guardAdapter(adapter: HarnessProvider, id: string, generation: Generation): HarnessProvider {
  const methods = new Map<PropertyKey, { method: unknown; guarded: (...args: unknown[]) => unknown }>();
  return new Proxy(adapter, {
    get(target, key) {
      const method = Reflect.get(target, key, target);
      if (typeof method !== "function") return method;
      const known = methods.get(key);
      if (known && known.method === method) return known.guarded;
      const guarded = (...args: unknown[]): unknown => {
        if (key === "dispose") {
          generation.end();
          return Reflect.apply(method, target, args);
        }
        generation.check(`provider ${id} ${String(key)}`);
        return Reflect.apply(method, target, args);
      };
      methods.set(key, { method, guarded });
      return guarded;
    },
  });
}

export class ProviderRegistry {
  private disposing = false;
  private detached = false;
  private readonly backgroundProbes = new Set<Promise<void>>();
  private factories = new Map<string, ProviderFactory>();
  private byId = new Map<string, Instance>();
  private stored: ProviderInstanceConfig[] = [];
  private revisions: Record<string, number> = {};
  private eventListeners = new Set<EventListener>();
  private descriptorListeners = new Set<(descriptor: ProviderDescriptor) => void>();
  private readonly file: string;
  private readonly bestUses: ModelBestUses;
  /** The agent mesh's hooks, per instance id (WP7); offered to every provider that takes them. */
  private meshHooks: ((instanceId: string) => MeshHooks) | null = null;

  constructor(
    private readonly home: string,
    private readonly env: NodeJS.ProcessEnv,
    private readonly log: (line: string) => void,
    private readonly providerRemoved?: (id: string) => void,
    private readonly storeToolImage?: StoreToolImage,
    private readonly persistence = new Persistence(log),
    private readonly openIngress?: (instance: string, store: string) => Promise<import("./ingress.js").IngressSource>,
    private readonly decodeBudget?: import("./ingress-byte-stream.js").DecodeBudget,
  ) {
    this.file = path.join(home, "instances.json");
    this.bestUses = new ModelBestUses(home, (kind) => {
      for (const instance of this.byId.values()) {
        if (instance.config.kind === kind) this.setDescriptor(instance, instance.descriptor, false);
      }
    }, log, undefined, persistence);
  }

  /** The agent mesh: offer the `hird` tools to every provider instance, now and when created. */
  setMeshHooks(hooks: ((instanceId: string) => MeshHooks) | null): void {
    this.meshHooks = hooks;
    for (const i of this.byId.values()) i.provider?.attachMesh?.(hooks ? hooks(i.config.id) : null);
  }

  /** Registers a provider kind. Call before `load`. */
  registerKind(factory: ProviderFactory): void {
    this.factories.set(factory.kind, factory);
  }

  kinds(): string[] {
    return [...this.factories.keys()];
  }

  onEvent(listener: EventListener): () => void {
    this.eventListeners.add(listener);
    return () => this.eventListeners.delete(listener);
  }

  onDescriptor(listener: (descriptor: ProviderDescriptor) => void): () => void {
    this.descriptorListeners.add(listener);
    return () => this.descriptorListeners.delete(listener);
  }

  /** Reads the stored configuration and creates every instance (not yet probed). */
  load(): void {
    const recovered = recoveryJson<InstancesFile>(this.file);
    const file = recovered === undefined ? { instances: [] } : recovered;
    if (!recoveryObject(file) || !Array.isArray(file.instances) || file.instances.some((instance) => !recoveryObject(instance) ||
      typeof instance.id !== "string" || typeof instance.kind !== "string") ||
      (file.revisions !== undefined && (!recoveryObject(file.revisions) || Object.values(file.revisions).some((value) => !Number.isSafeInteger(value))))) {
      throw new RecoveryError(this.file, "invalid provider instance snapshot");
    }
    this.stored = file.instances ?? [];
    this.revisions = file.revisions ?? {};
    for (const config of this.configs()) this.materialise(config);
  }

  /** Stored configurations plus implicit defaults, as `providerInstance/list` shows them. */
  configs(): ProviderInstanceConfig[] {
    const out: ProviderInstanceConfig[] = [];
    for (const f of this.factories.values()) {
      if (!f.implicit(this.env)) continue;
      const id = implicitId(f.kind);
      const stored = this.stored.find((c) => c.id === id);
      out.push(stored ?? { id, kind: f.kind, enabled: true, backend: "auto", implicit: true });
    }
    for (const c of this.stored) if (!c.implicit) out.push(c);
    return out;
  }

  private save(): void {
    this.persistence.replaceSync(this.file, "instances.json", JSON.stringify({ instances: this.stored, revisions: this.revisions } satisfies InstancesFile));
  }

  private displayName(config: ProviderInstanceConfig, base?: string): string {
    const kind = base ?? kindDisplayName(config.kind);
    return config.name ? `${kind} · ${config.name}` : kind;
  }

  // ── The harness home (P300) ────────────────────────────────────────────────────────────

  /** The kind's harness home, when it has one the user may set. */
  private homeOf(kind: string): HarnessHome | undefined {
    return this.factories.get(kind)?.home;
  }

  /** Capabilities that come from the kind and hirdd, not from a probe. */
  private ownCapabilities(kind: string): Capability[] {
    const caps: Capability[] = ["modelAvailability"];
    if (this.homeOf(kind)) caps.push("configurableHome");
    if (hasModelBestUse(kind)) caps.push("modelBestUse");
    return caps;
  }

  /**
   * The home an instance uses with this configuration (P300), or null for a kind without one.
   * Precedence: the instance's `home`; then the kind's variable in the instance's `env`; then
   * in the daemon's environment (on WSL that carries P297's `.bashrc` exports); then the
   * harness default.
   */
  configuredHome(config: ProviderInstanceConfig): string | null {
    const h = this.homeOf(config.kind);
    if (!h) return null;
    const fromEnv = (v: string | undefined) => (v && v.length > 0 ? v : null);
    return config.home ?? fromEnv(config.env?.[h.variable]) ?? fromEnv(this.env[h.variable]) ?? h.defaultHome(this.env);
  }

  /** The configuration the provider applies: `home` put in `env` under the kind's variable. */
  private applied(config: ProviderInstanceConfig): ProviderInstanceConfig {
    const h = this.homeOf(config.kind);
    if (!h || !config.home) return config;
    return { ...config, env: { ...(config.env ?? {}), [h.variable]: config.home } };
  }

  /** A home as typed: trimmed, `~` expanded against the daemon's home; an existing folder. */
  private checkHome(kind: string, raw: unknown): string {
    if (!this.homeOf(kind)) throw new RpcError("capability_missing", `a ${kind} instance has no harness home to set`);
    if (typeof raw !== "string") throw new RpcError("invalid_params", "home must be a path");
    let p = raw.trim();
    const userHome = this.env.HOME ?? this.env.USERPROFILE;
    if (userHome && (p === "~" || p.startsWith("~/"))) p = path.join(userHome, p.slice(1));
    if (!path.isAbsolute(p)) throw new RpcError("invalid_params", `the harness home must be an absolute path: ${raw}`);
    p = path.normalize(p);
    if (p.length > 1) p = p.replace(/[\\/]+$/, "") || p;
    let dir = false;
    try {
      dir = fs.statSync(p).isDirectory();
    } catch {
      dir = false;
    }
    if (!dir) throw new RpcError("invalid_params", `there is no folder at ${p} on this target`);
    return p;
  }

  /**
   * Whether two homes of one kind lead to the same store: the same store key, as the kind's
   * probe would report it. Codex's key is the real path, so a symlink to the same folder is the
   * same store; Claude Code's is the resolved path, so it is not, and its threads would not
   * follow — the user is asked.
   */
  private sameStore(kind: string, a: string, b: string): boolean {
    const h = this.homeOf(kind);
    return !h || h.storeKey(a) === h.storeKey(b);
  }

  private placeholder(config: ProviderInstanceConfig, status: ProviderDescriptor["status"], message?: string): ProviderDescriptor {
    const home = this.configuredHome(config);
    return {
      instance: config.id,
      kind: config.kind,
      name: config.name ?? null,
      displayName: this.displayName(config),
      backend: "sdk",
      store: home ? { key: null, home } : { key: null },
      status,
      statusMessage: message ?? null,
      capabilities: this.ownCapabilities(config.kind),
      models: [],
      modelsComplete: false,
      modes: [],
      revision: this.revisions[config.id] ?? 0,
    };
  }

  private materialise(config: ProviderInstanceConfig): Instance {
    const generation = new Generation();
    const factory = this.factories.get(config.kind);
    let provider: HarnessProvider | null = null;
    let descriptor: ProviderDescriptor;
    if (!factory) {
      descriptor = this.placeholder(config, "notInstalled", `this hirdd has no provider of kind "${config.kind}"`);
    } else if (!config.enabled) {
      descriptor = this.placeholder(config, "disabled");
    } else {
      const stateDir = path.join(this.home, "providers", config.id);
      ensureDir(stateDir);
      syncDirectory(path.dirname(stateDir));
      syncDirectory(this.home);
      provider = guardAdapter(factory.create({
        config: this.applied(config),
        stateDir,
        persistence: this.persistence,
        ...(this.openIngress ? { openIngress: (store: string) => this.openIngress!(config.id, store) } : {}),
        decodeBudget: this.decodeBudget,
        home: this.home,
        env: this.env,
        log: (l) => this.log(`[${config.id}] ${l}`),
        storeToolImage: this.storeToolImage,
      }), config.id, generation);
      if (this.meshHooks) provider.attachMesh?.(this.meshHooks(config.id));
      descriptor = this.placeholder(config, "probing");
    }
    const instance: Instance = { config, provider, descriptor, catalog: [] };
    if (provider) {
      const off = provider.events.on((event) => {
        const binding = { instance, store: instance.descriptor.store.key ?? null };
        if (event.type === "descriptorChanged" && !this.disposing) {
          const probe = this.probe(config.id);
          this.backgroundProbes.add(probe);
          const remove = () => this.backgroundProbes.delete(probe);
          void probe.then(remove, remove);
        }
        let accepted = true;
        for (const l of [...this.eventListeners]) {
          const result: unknown = l(config.id, event, binding);
          if (result === false) accepted = false;
        }
        return accepted;
      });
      instance.off = () => {
        generation.end();
        off();
        instance.off = undefined;
      };
    }
    this.byId.set(config.id, instance);
    return instance;
  }

  all(): Instance[] {
    return [...this.byId.values()];
  }

  get(id: string): Instance | undefined {
    return this.byId.get(id);
  }

  require(id: string): Instance {
    const i = this.byId.get(id);
    if (!i) throw new RpcError("instance_not_found", `no provider instance ${id} on this target`);
    return i;
  }

  /** The instance's provider, or the reason it cannot be used. */
  usable(id: string): { instance: Instance; provider: HarnessProvider } {
    const instance = this.require(id);
    const d = instance.descriptor;
    if (!instance.provider || d.status === "disabled" || d.status === "notInstalled") {
      throw new RpcError("provider_unavailable", d.statusMessage ?? `${d.displayName} is ${d.status}`);
    }
    if (d.status === "needsAuth") throw new RpcError("needs_auth", d.statusMessage ?? `${d.displayName} is not signed in`);
    if (d.status !== "ready" && d.status !== "probing") {
      throw new RpcError("provider_unavailable", d.statusMessage ?? `${d.displayName} is ${d.status}`);
    }
    return { instance, provider: instance.provider };
  }

  /** Re-probes one instance or all; pushes descriptor changes with a higher revision. */
  async probe(id?: string): Promise<void> {
    const targets = id ? [this.require(id)] : this.all();
    await Promise.all(targets.map((i) => this.probeOne(i)));
  }

  private async probeOne(instance: Instance): Promise<void> {
    if (!instance.provider) return;
    let result: ProbeResult;
    try {
      result = await instance.provider.probe();
    } catch (e) {
      this.log(`probe of ${instance.config.id} failed: ${(e as Error).message}`);
      this.setDescriptor(instance, {
        ...instance.descriptor,
        status: "unreachable",
        statusMessage: `probe failed: ${(e as Error).message}`,
      });
      return;
    }
    instance.catalog = result.models;
    this.setDescriptor(instance, {
      instance: instance.config.id,
      kind: instance.config.kind,
      name: instance.config.name ?? null,
      displayName: this.displayName(instance.config, result.displayName),
      backend: result.backend,
      harnessVersion: result.harnessVersion ?? null,
      // A harness that did not say where its home is (not reachable, not signed in): the one
      // it is configured to use, so Settings can show it (P300).
      store: result.store.home || !this.homeOf(instance.config.kind) ? result.store : { ...result.store, home: this.configuredHome(instance.config) },
      status: result.status,
      statusMessage: result.statusMessage ?? null,
      // Thread placement, retaining fork child links and the in-use re-check are hirdd capabilities;
      // `configurableHome` the kind's (P300), whatever the probe found.
      capabilities: [...result.capabilities, ...["threadMove" as const, "forkKeepChildren" as const, "threadCheckControl" as const, ...this.ownCapabilities(instance.config.kind)].filter((c) => !result.capabilities.includes(c))],
      models: result.models,
      modelsComplete: result.modelsComplete,
      modes: result.modes,
      revision: instance.descriptor.revision,
      // When the model list was last read from the harness (a probe that got none keeps the last time).
      ...(result.models.length > 0 || result.modelsComplete ? { modelsReadAt: result.modelsReadAt ?? new Date().toISOString() } : instance.descriptor.modelsReadAt ? { modelsReadAt: instance.descriptor.modelsReadAt } : {}),
      ...(result.backendOrigin ? { backendOrigin: result.backendOrigin } : {}),
      // Who can take dictation, for any composer (P392); a ready offer goes with its capability.
      ...(result.imageGenerationBackend ? { imageGenerationBackend: result.imageGenerationBackend } : {}),
      ...(result.transcription ? { transcription: result.transcription } : {}),
      ...(result.maintenance ? { maintenance: result.maintenance } : {}),
    });
  }

  private setDescriptor(instance: Instance, next: ProviderDescriptor, observe = true, config = instance.config): void {
    // Ignore a probe finishing after its instance was replaced or removed.
    if (this.detached || this.byId.get(config.id) !== instance) return;
    const off = new Set(config.disabledModelIds ?? []);
    const fallback = this.needsModelFallback(instance.catalog, off)
      ? instance.catalog.find((m) => !m.hidden && !off.has(m.id))?.id : undefined;
    const models: ModelInfo[] = [];
    const disabledModels: ModelInfo[] = [];
    if (observe && hasModelBestUse(config.kind)) this.bestUses.observe(config.kind, instance.catalog);
    for (const model of instance.catalog) {
      const bestUse = this.bestUses.model(config.kind, modelUseId(model));
      const disabled = off.has(model.id);
      const entry = { ...model, ...(bestUse ? { bestUse } : {}) };
      if (disabled) disabledModels.push({ ...entry, isDefault: false });
      else models.push(fallback ? { ...entry, isDefault: model.id === fallback } : entry);
    }
    const { disabledModels: _previous, approvalExplanationModel: _explanationModel, ...descriptor } = next;
    const capabilities = descriptor.capabilities ?? [];
    next = {
      ...descriptor, models, ...(disabledModels.length ? { disabledModels } : {}),
      ...(instance.provider?.explainCommand && !capabilities.includes("commandExplanations")
        ? { capabilities: [...capabilities, "commandExplanations" as const] } : {}),
      ...(config.approvalExplanationModel ? { approvalExplanationModel: config.approvalExplanationModel } : {}),
    };
    const same = canonical({ ...next, revision: 0 }) === canonical({ ...instance.descriptor, revision: 0 });
    if (same && instance.descriptor.revision > 0 && config === instance.config) return;
    const revision = (this.revisions[config.id] ?? 0) + 1;
    const revisions = { ...this.revisions, [config.id]: revision };
    let instances = this.stored;
    if (config !== instance.config) {
      instances = [...this.stored];
      const index = instances.findIndex((c) => c.id === config.id);
      if (index < 0) instances.push(config);
      else instances[index] = config;
    }
    this.persistence.replaceSync(this.file, "instances.json", JSON.stringify({ instances, revisions } satisfies InstancesFile));
    this.revisions = revisions;
    this.stored = instances;
    instance.config = config;
    instance.descriptor = { ...next, revision };
    for (const l of [...this.descriptorListeners]) l(instance.descriptor);
  }

  waitForModelBestUses(): Promise<void> {
    return this.bestUses.waitForCurrent();
  }

  private needsModelFallback(catalog: ModelInfo[], off: Set<string>): boolean {
    if (!off.size) return false;
    const advertised = catalog.find((m) => m.isDefault);
    // When the harness does not identify a default, ask for a known enabled model explicitly.
    return !advertised || off.has(advertised.id);
  }

  modelIsOff(instance: Instance, model: string): boolean {
    return instance.config.disabledModelIds?.includes(model) ?? false;
  }

  /** Leave an unrestricted harness default implicit; otherwise use an enabled model. */
  defaultModelOverride(instance: Instance): string | null {
    const off = new Set(instance.config.disabledModelIds ?? []);
    if (!this.needsModelFallback(instance.catalog, off)) return null;
    const fallback = instance.descriptor.models?.find((m) => m.isDefault);
    if (fallback) return fallback.id;
    throw new RpcError("model_unavailable", `No enabled models are available for ${instance.descriptor.displayName}`);
  }

  setModelEnabled(instanceId: string, modelId: string, enabled: unknown): boolean {
    if (typeof enabled !== "boolean") throw new RpcError("invalid_params", "enabled must be true or false");
    const instance = this.require(instanceId);
    const current = this.stored.find((c) => c.id === instanceId) ?? instance.config;
    const disabled = new Set(current.disabledModelIds ?? []);
    if (!instance.catalog.some((entry) => entry.id === modelId)) {
      throw new RpcError("model_unavailable", `${modelId} is not offered by ${instance.descriptor.displayName} now`);
    }
    if (disabled.has(modelId) === !enabled) return false;
    if (enabled) disabled.delete(modelId);
    else disabled.add(modelId);
    const config = { ...current };
    if (disabled.size) config.disabledModelIds = [...disabled];
    else delete config.disabledModelIds;
    this.setDescriptor(instance, instance.descriptor, false, config);
    return true;
  }

  setModelBestUse(instanceId: string, modelId: string, expectedId: string, summary: unknown): void {
    const instance = this.require(instanceId);
    if (!hasModelBestUse(instance.config.kind)) throw new RpcError("capability_missing", "This provider has no model guidance");
    const model = instance.catalog.find((entry) => entry.id === modelId);
    if (!model || modelUseId(model) !== expectedId) {
      throw new RpcError("invalid_params", "The model changed while you were editing. Reopen its current guidance.");
    }
    this.bestUses.set(instance.config.kind, modelUseId(model), summary);
  }

  // ── providerInstance/* ─────────────────────────────────────────────────────────────────

  async add(params: ProviderInstanceAddParams): Promise<ProviderInstanceConfig> {
    if (typeof params.kind !== "string" || !this.factories.has(params.kind)) {
      throw new RpcError("invalid_params", `this hirdd has no provider of kind "${String(params.kind)}"`);
    }
    const config: ProviderInstanceConfig = {
      id: randomId("pi_", 9),
      kind: params.kind,
      enabled: params.enabled !== false,
      backend: params.backend ?? "auto",
    };
    if (params.name) config.name = params.name;
    if (params.endpoint) config.endpoint = params.endpoint;
    if (params.env && Object.keys(params.env).length > 0) config.env = params.env;
    if (params.home !== undefined && params.home !== null && params.home !== "") config.home = this.checkHome(params.kind, params.home);
    this.stored.push(config);
    this.save();
    const instance = this.materialise(config);
    for (const l of [...this.descriptorListeners]) l(instance.descriptor);
    await this.probeOne(instance);
    return config;
  }

  async update(params: ProviderInstanceUpdateParams): Promise<ProviderInstanceConfig> {
    const instance = this.require(params.id);
    const config: ProviderInstanceConfig = { ...instance.config };
    if (params.backend !== undefined && params.backend !== null) config.backend = params.backend;
    if (params.enabled !== undefined && params.enabled !== null) config.enabled = params.enabled;
    if (params.name !== undefined) {
      if (params.name === null || params.name === "") delete config.name;
      else config.name = params.name;
    }
    if (params.endpoint !== undefined) {
      if (params.endpoint === null) delete config.endpoint;
      else config.endpoint = params.endpoint;
    }
    if (params.env !== undefined && params.env !== null) config.env = params.env;
    if (params.home !== undefined) {
      if (params.home === null || params.home === "") delete config.home;
      else config.home = this.checkHome(config.kind, params.home);
    }
    // Another store (P10, P300): asked for only once the user confirmed it; the instance's
    // threads stay bound to the store they belong to and show unavailable meanwhile.
    if ((params.home !== undefined || (params.env !== undefined && params.env !== null)) && params.confirmStoreChange !== true) {
      const next = this.configuredHome(config);
      const current = instance.descriptor.store.home ?? this.configuredHome(instance.config);
      if (next && current && !this.sameStore(config.kind, current, next)) {
        throw new RpcError("store_change", `${instance.descriptor.displayName} would use another store: ${next} instead of ${current}. Its threads stay with ${current} and show unavailable until it is changed back.`, { current, next });
      }
    }
    // "Trust folders HIRD works in" (D147): absent in the stored configuration means on.
    if (params.trustFolders === true) delete config.trustFolders;
    else if (params.trustFolders === false) config.trustFolders = false;
    // "When the limit is reached" (P630): absent means nothing; only under `limitReached`.
    if (params.onLimit !== undefined && params.onLimit !== null) {
      if (params.onLimit === "nothing") delete config.onLimit;
      else if (params.onLimit !== "resumeAtReset") throw new RpcError("invalid_params", `unknown limit action ${String(params.onLimit)}`);
      else if (!(instance.descriptor.capabilities ?? []).includes("limitReached")) {
        throw new RpcError("capability_missing", `${instance.descriptor.displayName} does not report when a usage limit ends a turn`);
      } else config.onLimit = "resumeAtReset";
    }
    if (params.approvalExplanationModel !== undefined) {
      if (!instance.provider?.explainCommand) {
        throw new RpcError("capability_missing", "this provider cannot explain command approvals");
      }
      const model = params.approvalExplanationModel;
      if (model === null) delete config.approvalExplanationModel;
      else if (instance.descriptor.models?.some((m) => m.id === model && !m.hidden)) config.approvalExplanationModel = model;
      else throw new RpcError("invalid_params", "choose an enabled explanation model from this instance");
      // This preference lives in hirdd, so changing it alone does not reconnect the harness.
      if (canonical({ ...config, approvalExplanationModel: null }) === canonical({ ...instance.config, approvalExplanationModel: null })) {
        this.setDescriptor(instance, instance.descriptor, false, config);
        return config;
      }
    }
    const idx = this.stored.findIndex((c) => c.id === config.id);
    if (idx >= 0) this.stored[idx] = config;
    else this.stored.push(config);
    this.save();
    // Only hirdd's own switch changed: the provider and its connection are kept.
    const ownOnly = (params.trustFolders !== undefined && params.trustFolders !== null) || (params.onLimit !== undefined && params.onLimit !== null);
    if (ownOnly && canonical({ ...config, trustFolders: null, onLimit: null }) === canonical({ ...instance.config, trustFolders: null, onLimit: null })) {
      instance.config = config;
      return config;
    }
    await instance.provider?.dispose().catch(() => {});
    instance.off?.();
    this.providerRemoved?.(instance.config.id);
    const next = this.materialise(this.stored.find((c) => c.id === config.id) ?? config);
    next.descriptor = { ...next.descriptor, revision: instance.descriptor.revision };
    await this.probeOne(next);
    if (!next.provider) this.setDescriptor(next, { ...next.descriptor });
    return next.config;
  }

  async remove(id: string): Promise<void> {
    const instance = this.require(id);
    if (instance.config.implicit) {
      throw new RpcError("invalid_params", "an implicit default instance cannot be removed; disable it instead");
    }
    await instance.provider?.dispose().catch(() => {});
    instance.off?.();
    this.providerRemoved?.(instance.config.id);
    this.byId.delete(id);
    this.stored = this.stored.filter((c) => c.id !== id);
    this.save();
  }

  async dispose(): Promise<void> {
    this.disposing = true;
    await Promise.allSettled(this.backgroundProbes);
    if (this.detached) return;
    const settled = await Promise.allSettled([...this.byId.values()].map(async (instance) => {
      try {
        await instance.provider?.dispose();
      } finally {
        instance.off?.();
      }
    }));
    const failed = settled.find((result): result is PromiseRejectedResult => result.status === "rejected");
    if (failed) throw failed.reason;
  }

  /** Close the HIRD side of the boundary even when a provider never confirms disposal. */
  detach(): void {
    this.detached = true;
    for (const instance of this.byId.values()) instance.off?.();
  }
}
