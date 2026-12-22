/**
 * The value of `setConfig("llmEndpoint", …)`. It saves the AI provider, base
 * URL and a newly entered API key in one write, so the key is stored for
 * exactly the endpoint shown beside it, even if another window changes the
 * endpoint at the same time.
 */
export interface LlmEndpointSetting {
  provider: string | null;
  baseUrl: string | null;
  apiKey?: string;
}

/**
 * Leaves the key out when the field holds nothing new (empty, or the redacted
 * placeholder the service returned); the saved key then stays only if the
 * endpoint does not change.
 */
export function llmEndpointSetting(
  provider: string,
  baseUrl: string,
  apiKey: string,
): LlmEndpointSetting {
  const setting: LlmEndpointSetting = { provider: provider || null, baseUrl: baseUrl || null };
  if (apiKey && !apiKey.startsWith("****")) setting.apiKey = apiKey;
  return setting;
}
