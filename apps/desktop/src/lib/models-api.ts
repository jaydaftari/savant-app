/** Model catalog and service setup. Credentials go directly to Rust and the system keychain. */
import { invoke } from "@tauri-apps/api/core";

export interface ModelInfo {
  id: string;
  name: string;
  maker: string;
  family: "open" | "premium" | "custom";
  tier: "included" | "low_cost" | "premium" | "own_key";
  provider: "anthropic" | "chatgpt" | "compatible" | "claudecode";
  provider_model: string;
  endpoint: string | null;
  context_window: number;
  strengths: string;
  tools: boolean;
  readiness: "ready" | "needs key" | "needs sign-in" | "not running" | "set up";
}
export interface EndpointStatus {
  name: string;
  url: string;
  has_key: boolean;
  running: boolean | null;
  /** One Savant knows the address of, as opposed to one you added. */
  builtin: boolean;
  /** On this computer, so it needs no key. */
  local: boolean;
}
/** A model as its service lists it. */
export interface ServiceModel {
  id: string;
  name: string;
  context_window: number | null;
  tools: boolean | null;
}
export interface ModelList {
  models: ModelInfo[];
  endpoints: EndpointStatus[];
  default_model: string | null;
  has_anthropic_key: boolean;
}
export const modelsApi = {
  list: () => invoke<ModelList>("list_models"),
  setKey: (name: string, key: string) => invoke<void>("set_endpoint_key", { name, key }),
  setUrl: (name: string, url: string) => invoke<void>("set_endpoint_url", { name, url }),
  setDefault: (id: string) => invoke<void>("set_default_model", { id }),
  /** Every model the service offers your key. */
  serviceModels: (name: string) => invoke<ServiceModel[]>("service_models", { name }),
  /** Adds any model the service offers; returns its id here. */
  addModel: (endpoint: string, model: ServiceModel | { id: string }) =>
    invoke<string>("add_custom_model", {
      endpoint,
      model: model.id,
      name: "name" in model ? model.name : null,
      contextWindow: "context_window" in model ? model.context_window : null,
      tools: "tools" in model ? model.tools : null,
    }),
  removeModel: (id: string) => invoke<void>("remove_custom_model", { id }),
  /** Forgets a service's key and the models you added on it (and its address, if you added it). */
  removeService: (name: string) => invoke<void>("remove_endpoint", { name }),
};
export const tierLabel = { included: "Included", low_cost: "Low cost", premium: "Premium", own_key: "Your key" };
