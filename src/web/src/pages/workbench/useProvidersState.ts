import { useMemo, useState } from 'react'
import { toApiError } from '@/services/api'
import { gatewayApi } from '@/services/gateway'
import { modelManagementApi } from '@/services/modelManagement'
import { useApiQuery } from '@/hooks/useApiQuery'
import { queryKeys } from '@/services/queryKeys'
import type { ModelUsageMetric } from '@/pages/dashboard/types'
import type {
  DefaultsConfig,
  EndpointRoutingConfig,
  GatewayConfig,
  ProviderConfig
} from '@/types/providers'
import type { WorkbenchConfigState } from './useWorkbenchConfig'
import {
  resolveModelLabel,
  routeTargetMatchesProvider,
  summarizeProviderTraffic,
  type AnthropicHeaderOption,
  type ProviderTestResult,
  type ProviderTrafficObservation
} from './shared'

/**
 * Provider state for the providers workbench: list filtering, create/update
 * saves, deletion (including route cleanup) and connection testing with the
 * latest result kept per provider.
 */
export function useProvidersState(base: WorkbenchConfigState) {
  const { t, pushToast, config, setConfig, configQuery, customEndpoints, ensureConfig } = base

  const [providerSearch, setProviderSearch] = useState('')
  const [providerTypeFilter, setProviderTypeFilter] = useState<string>('all')
  const [testingProviderId, setTestingProviderId] = useState<string | null>(null)
  const [testResults, setTestResults] = useState<Record<string, ProviderTestResult>>({})
  const [testDialogOpen, setTestDialogOpen] = useState(false)
  const [testDialogProvider, setTestDialogProvider] = useState<ProviderConfig | null>(null)
  const [testDialogUsePreset, setTestDialogUsePreset] = useState(true)
  const [testDialogPreservedExtras, setTestDialogPreservedExtras] = useState<Record<string, string>>({})
  const [noModelDialogProvider, setNoModelDialogProvider] = useState<ProviderConfig | null>(null)

  const providers = config?.providers ?? []
  const providerCount = providers.length

  // Real-request observation for the rail. Same query key/params as the models
  // catalog, so both pages share one 7-day aggregate instead of re-querying.
  const trafficQuery = useApiQuery<ModelUsageMetric[]>(
    queryKeys.stats.model(7, 50),
    { url: '/api/stats/model', method: 'GET', params: { days: 7, limit: 50 } },
    { retry: false, refetchOnWindowFocus: false }
  )
  const providerTraffic = useMemo(() => {
    const metrics = trafficQuery.data
    const map: Record<string, ProviderTrafficObservation> = {}
    for (const provider of providers) {
      map[provider.id] = summarizeProviderTraffic(provider.id, metrics)
    }
    return map
  }, [providers, trafficQuery.data])

  const filteredProviders = useMemo(() => {
    return providers.filter((provider) => {
      const matchesType = providerTypeFilter === 'all' || (provider.type ?? 'custom') === providerTypeFilter
      if (!matchesType) return false

      const keyword = providerSearch.trim().toLowerCase()
      if (!keyword) return true

      const haystack = [
        provider.id,
        provider.label ?? '',
        provider.baseUrl ?? '',
        provider.defaultModel ?? '',
        ...(provider.models?.map((model) => model.id) ?? [])
      ]
        .join(' ')
        .toLowerCase()

      return haystack.includes(keyword)
    })
  }, [providerSearch, providerTypeFilter, providers])

  const defaultLabels = useMemo(() => {
    const labels = new Map<string, string>()
    for (const provider of providers) {
      if (!provider.defaultModel || !provider.models) continue
      const matched = provider.models.find((model) => model.id === provider.defaultModel)
      if (matched) {
        labels.set(provider.id, resolveModelLabel(matched))
      }
    }
    return labels
  }, [providers])

  const anthropicTestHeaderOptions = useMemo<AnthropicHeaderOption[]>(
    () => [
      {
        key: 'anthropic-beta',
        value: 'claude-code-20250219,interleaved-thinking-2025-05-14,fine-grained-tool-streaming-2025-05-14',
        label: t('providers.testDialog.options.beta.label'),
        description: t('providers.testDialog.options.beta.description')
      }
    ],
    [t]
  )

  const handleCreateProvider = async (payload: ProviderConfig) => {
    if (!config) {
      throw new Error(t('settings.toast.missingConfig'))
    }
    const nextConfig: GatewayConfig = {
      ...config,
      providers: [...providers, payload]
    }
    const revision = await gatewayApi.saveConfig(nextConfig)
    setConfig({ ...nextConfig, revision })
    void configQuery.refetch()
    pushToast({
      title: t('providers.toast.createSuccess', { name: payload.label || payload.id }),
      variant: 'success'
    })
  }

  const handleUpdateProvider = async (payload: ProviderConfig) => {
    if (!config) {
      throw new Error(t('settings.toast.missingConfig'))
    }
    const nextConfig: GatewayConfig = {
      ...config,
      providers: providers.map((item) => (item.id === payload.id ? payload : item))
    }
    const revision = await gatewayApi.saveConfig(nextConfig)
    setConfig({ ...nextConfig, revision })
    void configQuery.refetch()
    pushToast({
      title: t('providers.toast.updateSuccess', { name: payload.label || payload.id }),
      variant: 'success'
    })
  }

  const recordTestResult = (providerId: string, result: ProviderTestResult) => {
    setTestResults((previous) => ({
      ...previous,
      [providerId]: result
    }))
  }

  const handleTestConnection = async (
    provider: ProviderConfig,
    options?: { headers?: Record<string, string>; query?: string }
  ) => {
    setTestingProviderId(provider.id)
    try {
      // The panel always passes the serialized draft — send it along so the
      // test respects unsaved URL/key/model edits (it wins over the saved
      // lookup on the backend).
      const payload: {
        provider: ProviderConfig
        headers?: Record<string, string>
        query?: string
      } = { provider }
      if (options?.headers && Object.keys(options.headers).length > 0) {
        payload.headers = options.headers
      }
      if (options?.query && options.query.trim().length > 0) {
        payload.query = options.query.trim()
      }

      const response = await modelManagementApi.testProvider(provider.id, payload)
      if (response.ok) {
        recordTestResult(provider.id, {
          ok: true,
          status: response.status,
          statusText: response.statusText,
          durationMs: response.durationMs,
          testedAt: Date.now()
        })
        pushToast({
          title: t('providers.toast.testSuccess'),
          description: t('providers.toast.testSuccessDesc', {
            status: response.status,
            duration: response.durationMs ? `${response.durationMs} ms` : '—'
          }),
          variant: 'success'
        })
        return
      }

      recordTestResult(provider.id, {
        ok: false,
        status: response.status,
        statusText: response.statusText,
        durationMs: response.durationMs,
        message: `${response.status} ${response.statusText}`,
        testedAt: Date.now()
      })
      pushToast({
        title: t('providers.toast.testFailure', {
          message: `${response.status} ${response.statusText}`
        }),
        variant: 'error'
      })
    } catch (error) {
      const apiError = toApiError(error)
      const message = apiError.status ? `${apiError.status} ${apiError.message}` : apiError.message
      recordTestResult(provider.id, {
        ok: false,
        status: apiError.status,
        message,
        testedAt: Date.now()
      })
      pushToast({
        title: t('providers.toast.testFailure', { message }),
        variant: 'error'
      })
    } finally {
      setTestingProviderId(null)
    }
  }

  const initiateTestConnection = (provider: ProviderConfig) => {
    const hasConfiguredModel =
      Boolean(provider.defaultModel?.trim()) ||
      Boolean(provider.models?.some((model) => model.id.trim().length > 0))
    if (!hasConfiguredModel) {
      setNoModelDialogProvider(provider)
      return
    }

    if (provider.type !== 'anthropic') {
      void handleTestConnection(provider)
      return
    }

    const providerHeaders = provider.extraHeaders ?? {}
    const recommendedLookup = new Map(
      anthropicTestHeaderOptions.map((option) => [option.key.toLowerCase(), option])
    )
    const preservedExtras: Record<string, string> = {}
    let presetDefault = true

    for (const option of anthropicTestHeaderOptions) {
      const match = Object.entries(providerHeaders).find(
        ([headerKey]) => headerKey.toLowerCase() === option.key.toLowerCase()
      )
      if (!match) continue

      const [headerName, headerValue] = match
      if (String(headerValue ?? '') !== option.value) {
        presetDefault = false
        preservedExtras[headerName] = String(headerValue ?? '')
      }
    }

    for (const [headerKey, headerValue] of Object.entries(providerHeaders)) {
      if (recommendedLookup.has(headerKey.toLowerCase())) continue
      preservedExtras[headerKey] = String(headerValue ?? '')
    }

    setTestDialogPreservedExtras(preservedExtras)
    setTestDialogUsePreset(presetDefault)
    setTestDialogProvider(provider)
    setTestDialogOpen(true)
  }

  const closeTestDialog = () => {
    setTestDialogOpen(false)
    setTestDialogProvider(null)
    setTestDialogUsePreset(true)
    setTestDialogPreservedExtras({})
  }

  const confirmTestDialog = async () => {
    if (!testDialogProvider) return

    const selectedHeaders: Record<string, string> = {}
    if (testDialogUsePreset) {
      for (const option of anthropicTestHeaderOptions) {
        selectedHeaders[option.key] = option.value
      }
    }

    const recognizedHeaders = new Map(
      anthropicTestHeaderOptions.map((option) => [option.key.toLowerCase(), option])
    )
    for (const [key, value] of Object.entries(testDialogPreservedExtras)) {
      const matchedOption = recognizedHeaders.get(key.toLowerCase())
      if (matchedOption && testDialogUsePreset) continue
      selectedHeaders[key] = value
    }

    const targetProvider = testDialogProvider
    closeTestDialog()
    await handleTestConnection(targetProvider, {
      headers: Object.keys(selectedHeaders).length > 0 ? selectedHeaders : undefined
    })
  }

  const handleDeleteProvider = async (provider: ProviderConfig) => {
    if (!ensureConfig()) return

    const nextProviders = providers
      .filter((item) => item.id !== provider.id)
      // Deleting a provider also drops it from aggregate-model member chains;
      // aggregate models left with no members are removed (the backend rejects
      // empty member lists on save).
      .map((item) => {
        if (item.type !== 'aggregate' || !item.models) return item
        const models = item.models
          .map((model) => ({
            ...model,
            members: (model.members ?? []).filter(
              (member) => member.target.split(':')[0] !== provider.id
            )
          }))
          .filter((model) => (model.members ?? []).length > 0)
        const defaultModel = models.some((model) => model.id === item.defaultModel)
          ? item.defaultModel
          : undefined
        return { ...item, models, defaultModel }
      })
    const sanitizeRoutes = (routes: Record<string, string> | undefined): Record<string, string> => {
      const nextRoutes: Record<string, string> = {}
      if (!routes) return nextRoutes

      for (const [source, target] of Object.entries(routes)) {
        if (!target) continue
        const [targetProvider] = target.split(':')
        if ((targetProvider && targetProvider === provider.id) || target === provider.id) {
          continue
        }
        nextRoutes[source] = target
      }

      return nextRoutes
    }
    // Protocol-scoped maps point at providers too. Leaving a stale target in
    // either family map makes the backend reject the whole save ("route target
    // references a missing provider"), which would block deletion entirely.
    const sanitizeScopedRoutes = (
      maps: EndpointRoutingConfig['modelRoutesByProtocol']
    ): EndpointRoutingConfig['modelRoutesByProtocol'] =>
      maps
        ? {
            anthropic: sanitizeRoutes(maps.anthropic),
            openai: sanitizeRoutes(maps.openai)
          }
        : undefined
    // Defaults point at provider targets too; leaving them behind makes the
    // gateway fall back to a provider that no longer exists.
    const sanitizeDefaults = (defaults: DefaultsConfig | undefined): DefaultsConfig | undefined => {
      if (!defaults) return defaults
      const clear = (target: string | null): string | null =>
        target && routeTargetMatchesProvider(target, provider.id) ? null : target
      return {
        ...defaults,
        completion: clear(defaults.completion),
        reasoning: clear(defaults.reasoning),
        background: clear(defaults.background)
      }
    }

    const currentRouting = config?.endpointRouting ?? {}
    const sanitizedAnthropic = sanitizeRoutes(currentRouting.anthropic?.modelRoutes ?? config?.modelRoutes ?? {})
    const sanitizedOpenAI = sanitizeRoutes(currentRouting.openai?.modelRoutes ?? {})
    const sanitizedCustomEndpoints = (config?.customEndpoints ?? customEndpoints).map((endpoint) => {
      const currentRoutingConfig = endpoint.routing
      if (!currentRoutingConfig) {
        return endpoint
      }

      const sanitizedDefaults = currentRoutingConfig.defaults
        ? sanitizeDefaults(currentRoutingConfig.defaults)
        : currentRoutingConfig.modelRoutes
          ? sanitizeDefaults(config!.defaults)
          : undefined

      return {
        ...endpoint,
        routing: {
          ...currentRoutingConfig,
          ...(sanitizedDefaults ? { defaults: sanitizedDefaults } : {}),
          ...(currentRoutingConfig.modelRoutes
            ? { modelRoutes: sanitizeRoutes(currentRoutingConfig.modelRoutes) }
            : {}),
          ...(currentRoutingConfig.modelRoutesByProtocol
            ? {
                modelRoutesByProtocol: sanitizeScopedRoutes(
                  currentRoutingConfig.modelRoutesByProtocol
                )
              }
            : {})
        }
      }
    })

    const nextConfig: GatewayConfig = {
      ...config!,
      providers: nextProviders,
      defaults: sanitizeDefaults(config!.defaults) ?? config!.defaults,
      modelRoutes: sanitizedAnthropic,
      customEndpoints: sanitizedCustomEndpoints,
      endpointRouting: {
        anthropic: {
          defaults: sanitizeDefaults(currentRouting.anthropic?.defaults ?? config!.defaults) ?? config!.defaults,
          modelRoutes: sanitizedAnthropic,
          ...(currentRouting.anthropic?.modelRoutesByProtocol
            ? {
                modelRoutesByProtocol: sanitizeScopedRoutes(
                  currentRouting.anthropic.modelRoutesByProtocol
                )
              }
            : {}),
          compatibility: currentRouting.anthropic?.compatibility
        },
        openai: {
          defaults: sanitizeDefaults(currentRouting.openai?.defaults ?? config!.defaults) ?? config!.defaults,
          modelRoutes: sanitizedOpenAI,
          ...(currentRouting.openai?.modelRoutesByProtocol
            ? {
                modelRoutesByProtocol: sanitizeScopedRoutes(
                  currentRouting.openai.modelRoutesByProtocol
                )
              }
            : {}),
          compatibility: currentRouting.openai?.compatibility
        }
      }
    }

    try {
      const revision = await gatewayApi.saveConfig(nextConfig)
      setConfig({ ...nextConfig, revision })
      pushToast({
        title: t('providers.toast.deleteSuccess', { name: provider.label || provider.id }),
        variant: 'success'
      })
      void configQuery.refetch()
    } catch (error) {
      pushToast({
        title: t('providers.toast.deleteFailure', {
          message: toApiError(error).message
        }),
        variant: 'error'
      })
    }
  }

  return {
    providers,
    providerCount,
    filteredProviders,
    providerSearch,
    setProviderSearch,
    providerTypeFilter,
    setProviderTypeFilter,
    defaultLabels,
    providerTraffic,
    testingProviderId,
    testResults,
    testDialogOpen,
    testDialogProvider,
    testDialogUsePreset,
    setTestDialogUsePreset,
    testDialogPreservedExtras,
    noModelDialogProvider,
    setNoModelDialogProvider,
    anthropicTestHeaderOptions,
    handleCreateProvider,
    handleUpdateProvider,
    handleDeleteProvider,
    handleTestConnection,
    initiateTestConnection,
    closeTestDialog,
    confirmTestDialog
  }
}

export type ProvidersState = ReturnType<typeof useProvidersState>
