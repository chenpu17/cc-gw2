import { useEffect, useMemo, useRef, useState } from 'react'
import { arrayMove } from '@dnd-kit/sortable'
import { useQueryClient } from '@tanstack/react-query'
import { toApiError, customEndpointsApi } from '@/services/api'
import { gatewayApi } from '@/services/gateway'
import { modelManagementApi } from '@/services/modelManagement'
import { queryKeys } from '@/services/queryKeys'
import { useAppMutation } from '@/hooks/useAppMutation'
import type {
  DefaultsConfig,
  EndpointRoutingConfig,
  GatewayConfig,
  RoutingPreset
} from '@/types/providers'
import type { WorkbenchConfigState } from './useWorkbenchConfig'
import {
  areRouteEntriesDirty,
  buildPresetsMap,
  createEntryId,
  deriveDefaultsFromConfig,
  deriveRoutesFromConfig,
  getEndpointFamilies,
  getSavedDefaultsFromConfig,
  getSavedRouteMapsFromConfig,
  isGeminiNativeProvider,
  ROUTE_SCOPES,
  routeTargetMatchesProvider,
  type ModelRouteEntry,
  type RouteScope,
  type ScopedRouteMaps
} from './shared'

/**
 * Routing state for the providers workbench: per-endpoint route entries,
 * presets and the OpenAI compatibility policy. All writes keep the
 * read-modify-PUT flow against GET/PUT /api/config. Which endpoint is being
 * edited is owned by the workbench page (route editor dialog state).
 */
export function useRoutingState(base: WorkbenchConfigState) {
  const { t, pushToast, config, setConfig, configQuery, customEndpoints, tabs, ensureConfig } = base
  const queryClient = useQueryClient()

  const [routesByEndpoint, setRoutesByEndpoint] = useState<Record<string, ModelRouteEntry[]>>({})
  const [routeError, setRouteError] = useState<Record<string, string | null>>({})
  const [savingRouteFor, setSavingRouteFor] = useState<string | null>(null)
  const [presetsByEndpoint, setPresetsByEndpoint] = useState<Record<string, RoutingPreset[]>>({})
  const [presetNameByEndpoint, setPresetNameByEndpoint] = useState<Record<string, string>>({})
  const [presetErrorByEndpoint, setPresetErrorByEndpoint] = useState<Record<string, string | null>>({})
  const [savingPresetFor, setSavingPresetFor] = useState<string | null>(null)
  const [applyingPreset, setApplyingPreset] = useState<{ endpoint: string; name: string } | null>(null)
  const [deletingPreset, setDeletingPreset] = useState<{ endpoint: string; name: string } | null>(null)
  const [savingCompatibilityPolicy, setSavingCompatibilityPolicy] = useState(false)
  const [presetDiffDialog, setPresetDiffDialog] = useState<{ endpoint: string; preset: RoutingPreset } | null>(null)
  const [defaultsByEndpoint, setDefaultsByEndpoint] = useState<Record<string, DefaultsConfig>>({})
  const [savingDefaultsFor, setSavingDefaultsFor] = useState<string | null>(null)
  // Single write gate for the route editor: routes, defaults, compatibility
  // and apply-preset all read-modify-PUT the same config, so two concurrent
  // saves would silently lose the earlier one's field. The ref closes
  // synchronously on rapid double-clicks (state is async and would lose the
  // race); writingEndpoint mirrors it so the UI can disable every save control
  // while any write is in flight.
  const writingRef = useRef<string | null>(null)
  const [writingEndpoint, setWritingEndpoint] = useState<string | null>(null)
  const beginWrite = (endpoint: string) => {
    writingRef.current = endpoint
    setWritingEndpoint(endpoint)
  }
  const endWrite = () => {
    writingRef.current = null
    setWritingEndpoint(null)
  }

  const endpointTabs = useMemo(() => tabs.filter((tab) => tab.key !== 'providers'), [tabs])

  useEffect(() => {    if (!configQuery.data) return

    const incoming = configQuery.data
    setRoutesByEndpoint((previous) => {
      const nextFromServer = deriveRoutesFromConfig(incoming, customEndpoints)
      if (!previous || Object.keys(previous).length === 0) {
        return nextFromServer
      }

      const merged: Record<string, ModelRouteEntry[]> = { ...nextFromServer }
      for (const [endpoint, previousEntries] of Object.entries(previous)) {
        if (!(endpoint in nextFromServer)) continue
        const savedRoutes = getSavedRouteMapsFromConfig(incoming, customEndpoints, endpoint)
        if (areRouteEntriesDirty(previousEntries, savedRoutes)) {
          merged[endpoint] = previousEntries
        } else {
          // Not dirty: adopt the server data but reuse existing entry ids so
          // rows do not remount (and lose input focus) on every refetch/poll.
          const idByKey = new Map(
            previousEntries.map((entry) => [`${entry.scope ?? 'all'}:${entry.source}`, entry.id])
          )
          merged[endpoint] = nextFromServer[endpoint].map((entry) => ({
            ...entry,
            id: idByKey.get(`${entry.scope}:${entry.source}`) ?? entry.id
          }))
        }
      }
      return merged
    })
    setDefaultsByEndpoint((previous) => {
      const nextFromServer = deriveDefaultsFromConfig(incoming, customEndpoints)
      if (!previous || Object.keys(previous).length === 0) {
        return nextFromServer
      }

      const merged: Record<string, DefaultsConfig> = { ...nextFromServer }
      for (const [endpoint, previousDefaults] of Object.entries(previous)) {
        if (!(endpoint in nextFromServer)) continue
        const savedDefaults = getSavedDefaultsFromConfig(incoming, customEndpoints, endpoint)
        if (JSON.stringify(previousDefaults) !== JSON.stringify(savedDefaults)) {
          merged[endpoint] = previousDefaults
        }
      }
      return merged
    })
    setRouteError({})
    setPresetsByEndpoint(buildPresetsMap(incoming, customEndpoints))
  }, [configQuery.data, customEndpoints])

  const providers = config?.providers ?? []

  // Explicit `providerId:modelId` / `providerId:*` targets must reference a
  // provider that exists; bare identifiers are resolved by the gateway against
  // the model catalog and can't be checked here. Returns the bad prefix, or
  // null when the target is valid or not checkable.
  const findUnknownTargetProvider = (target: string | null | undefined): string | null => {
    const trimmed = target?.trim()
    if (!trimmed || !trimmed.includes(':')) return null
    const providerId = trimmed.split(':', 1)[0].trim()
    if (!providerId) return trimmed
    return providers.some((provider) => provider.id === providerId) ? null : providerId
  }

  const providerModelOptions = useMemo(() => {
    const options: Array<{
      value: string
      label: string
      providerId?: string
      providerLabel?: string
      modelId?: string
      modelLabel?: string
      kind?: 'model' | 'passthrough' | 'custom'
      isDefault?: boolean
    }> = []
    const seen = new Set<string>()

    for (const provider of providers) {
      const providerDisplay =
        provider.label && provider.label !== provider.id
          ? `${provider.label} (${provider.id})`
          : provider.id
      const models = provider.models ?? []

      if (models.length > 0) {
        for (const model of models) {
          const value = `${provider.id}:${model.id}`
          if (seen.has(value)) continue
          seen.add(value)
          options.push({
            value,
            label: `${providerDisplay} · ${model.label ?? model.id}`,
            providerId: provider.id,
            providerLabel: providerDisplay,
            modelId: model.id,
            modelLabel: model.label ?? model.id,
            kind: 'model',
            isDefault: provider.defaultModel === model.id
          })
        }
      } else if (provider.defaultModel) {
        const value = `${provider.id}:${provider.defaultModel}`
        if (!seen.has(value)) {
          seen.add(value)
          options.push({
            value,
            label: `${providerDisplay} · ${provider.defaultModel}`,
            providerId: provider.id,
            providerLabel: providerDisplay,
            modelId: provider.defaultModel,
            modelLabel: provider.defaultModel,
            kind: 'model',
            isDefault: true
          })
        }
      }

      const passthroughValue = `${provider.id}:*`
      if (!seen.has(passthroughValue)) {
        seen.add(passthroughValue)
        options.push({
          value: passthroughValue,
          label: t('settings.routing.providerPassthroughOption', { provider: providerDisplay }),
          providerId: provider.id,
          providerLabel: providerDisplay,
          modelId: '*',
          modelLabel: '*',
          kind: 'passthrough'
        })
      }
    }

    for (const entry of Object.values(routesByEndpoint).flat()) {
      const target = entry.target.trim()
      if (target && !seen.has(target)) {
        seen.add(target)
        options.push({
          value: target,
          label: target,
          modelId: target,
          modelLabel: target,
          kind: 'custom'
        })
      }
    }

    return options
  }, [providers, routesByEndpoint, t])

  /** Target options valid for one route scope. Gemini never converts, so
   * Gemini-scoped rules only accept native Gemini providers (no aggregates).
   * The shared map of an endpoint that serves a Gemini path is pinned to the
   * same set by backend validation, because Gemini traffic falls back to it;
   * other family-scoped rules keep the full list. Existing custom values stay
   * visible so operators can see and remove invalid drafts. */
  const targetOptionsForEndpoint = (endpoint: string, scope: RouteScope = 'all') => {
    const tab = endpointTabs.find((item) => item.key === endpoint)
    const families = getEndpointFamilies(tab?.protocols)
    const requiresGeminiNative = scope === 'gemini' || (scope === 'all' && families.gemini)
    if (!requiresGeminiNative) return providerModelOptions
    const nativeProviderIds = new Set(
      providers.filter(isGeminiNativeProvider).map((provider) => provider.id)
    )
    return providerModelOptions.filter(
      (option) =>
        option.kind === 'custom' ||
        !option.providerId ||
        nativeProviderIds.has(option.providerId)
    )
  }

  const getSavedRoutes = (endpoint: string): ScopedRouteMaps => {
    if (!config) return { all: {}, anthropic: {}, openai: {}, gemini: {} }
    return getSavedRouteMapsFromConfig(config, customEndpoints, endpoint)
  }

  const isDirtyByEndpoint = useMemo(() => {
    const result: Record<string, boolean> = {}
    for (const tab of endpointTabs) {
      const entries = routesByEndpoint[tab.key] || []
      result[tab.key] = areRouteEntriesDirty(entries, getSavedRoutes(tab.key))
    }
    return result
  }, [config, customEndpoints, routesByEndpoint, endpointTabs])

  const isDefaultsDirtyByEndpoint = useMemo(() => {
    const result: Record<string, boolean> = {}
    if (!config) return result
    for (const tab of endpointTabs) {
      const draft = defaultsByEndpoint[tab.key]
      if (!draft) {
        result[tab.key] = false
        continue
      }
      const saved = getSavedDefaultsFromConfig(config, customEndpoints, tab.key)
      result[tab.key] = JSON.stringify(draft) !== JSON.stringify(saved)
    }
    return result
  }, [config, customEndpoints, defaultsByEndpoint, endpointTabs])

  const handleDefaultsChange = (endpoint: string, field: keyof DefaultsConfig, value: string | number | null) => {
    setDefaultsByEndpoint((previous) => ({
      ...previous,
      [endpoint]: {
        ...(previous[endpoint] ?? { completion: null, reasoning: null, background: null, longContextThreshold: 60000 }),
        [field]: value
      }
    }))
  }

  const handleSaveDefaults = async (endpoint: string) => {
    if (!ensureConfig()) return
    if (writingRef.current) return

    const draft = defaultsByEndpoint[endpoint]
    if (!draft) return

    const sanitized: DefaultsConfig = {
      completion: draft.completion?.trim() ? draft.completion.trim() : null,
      reasoning: draft.reasoning?.trim() ? draft.reasoning.trim() : null,
      background: draft.background?.trim() ? draft.background.trim() : null,
      longContextThreshold:
        Number.isFinite(draft.longContextThreshold) && draft.longContextThreshold > 0
          ? Math.floor(draft.longContextThreshold)
          : config!.defaults.longContextThreshold
    }

    // `providerId:model` targets are pinned; catch typos here instead of
    // letting the backend reject the whole config with a less specific error.
    for (const target of [sanitized.completion, sanitized.reasoning, sanitized.background]) {
      const unknownProvider = findUnknownTargetProvider(target)
      if (unknownProvider) {
        pushToast({
          title: t('settings.validation.routeUnknownProvider', { provider: unknownProvider }),
          variant: 'error'
        })
        return
      }
    }

    setSavingDefaultsFor(endpoint)
    beginWrite(endpoint)
    try {
      const customEndpoint = customEndpoints.find((item) => item.id === endpoint)
      if (customEndpoint) {
        const routing: EndpointRoutingConfig = {
          ...(customEndpoint.routing ?? {}),
          defaults: sanitized,
          modelRoutes: customEndpoint.routing?.modelRoutes ?? {}
        }
        await customEndpointsApi.update(endpoint, { routing })
        setConfig((previous) => {
          if (!previous) return previous
          const nextEndpoints = [...(previous.customEndpoints ?? [])]
          const endpointIndex = nextEndpoints.findIndex((item) => item.id === endpoint)
          if (endpointIndex === -1) return previous
          nextEndpoints[endpointIndex] = {
            ...nextEndpoints[endpointIndex],
            routing
          }
          return {
            ...previous,
            customEndpoints: nextEndpoints
          }
        })
        await queryClient.invalidateQueries({ queryKey: queryKeys.customEndpoints.all() })
      } else {
        const systemEndpoint = endpoint as 'anthropic' | 'openai'
        const nextConfig: GatewayConfig = {
          ...config!,
          endpointRouting: {
            ...(config!.endpointRouting ?? {}),
            [systemEndpoint]: {
              defaults: sanitized,
              modelRoutes:
                config!.endpointRouting?.[systemEndpoint]?.modelRoutes ??
                (systemEndpoint === 'anthropic' ? config!.modelRoutes ?? {} : {}),
              modelRoutesByProtocol:
                config!.endpointRouting?.[systemEndpoint]?.modelRoutesByProtocol ?? {},
              compatibility: config!.endpointRouting?.[systemEndpoint]?.compatibility
            }
          }
        }
        const revision = await gatewayApi.saveConfig(nextConfig)
        setConfig({ ...nextConfig, revision })
      }

      setDefaultsByEndpoint((previous) => ({
        ...previous,
        [endpoint]: sanitized
      }))
      pushToast({
        title: t('workbench.defaults.saveSuccess'),
        variant: 'success'
      })
      void configQuery.refetch()
    } catch (error) {
      pushToast({
        title: t('workbench.defaults.saveFailure', {
          message: toApiError(error).message
        }),
        variant: 'error'
      })
    } finally {
      setSavingDefaultsFor(null)
      endWrite()
    }
  }

  const syncPresets = (endpoint: string, presets: RoutingPreset[]) => {
    setPresetsByEndpoint((previous) => ({
      ...previous,
      [endpoint]: presets
    }))
    setConfig((previous) => {
      if (!previous) return previous

      if (endpoint === 'anthropic' || endpoint === 'openai' || endpoint === 'gemini') {
        return {
          ...previous,
          routingPresets: {
            ...previous.routingPresets,
            [endpoint]: presets
          }
        }
      }

      const nextEndpoints = [...(previous.customEndpoints ?? [])]
      const endpointIndex = nextEndpoints.findIndex((item) => item.id === endpoint)
      if (endpointIndex === -1) return previous

      nextEndpoints[endpointIndex] = {
        ...nextEndpoints[endpointIndex],
        routingPresets: presets
      }

      return {
        ...previous,
        customEndpoints: nextEndpoints
      }
    })
  }

  const handlePresetNameChange = (endpoint: string, value: string) => {
    setPresetNameByEndpoint((previous) => ({
      ...previous,
      [endpoint]: value
    }))
    if (!value.trim()) return

    setPresetErrorByEndpoint((previous) => ({
      ...previous,
      [endpoint]: null
    }))
  }

  const handleSavePreset = async (endpoint: string) => {
    if (!ensureConfig()) return
    if (writingRef.current) return

    const trimmed = (presetNameByEndpoint[endpoint] ?? '').trim()
    if (!trimmed) {
      setPresetErrorByEndpoint((previous) => ({
        ...previous,
        [endpoint]: t('modelManagement.validation.presetName')
      }))
      return
    }

    if ((presetsByEndpoint[endpoint] ?? []).some((preset) => preset.name.toLowerCase() === trimmed.toLowerCase())) {
      setPresetErrorByEndpoint((previous) => ({
        ...previous,
        [endpoint]: t('modelManagement.validation.presetDuplicate', { name: trimmed })
      }))
      return
    }

    setSavingPresetFor(endpoint)
    beginWrite(endpoint)
    try {
      const response = await modelManagementApi.savePreset(endpoint, trimmed)
      const presets = response.presets ?? []
      syncPresets(endpoint, presets)
      setPresetNameByEndpoint((previous) => ({
        ...previous,
        [endpoint]: ''
      }))
      setPresetErrorByEndpoint((previous) => ({
        ...previous,
        [endpoint]: null
      }))
      pushToast({
        title: t('modelManagement.toast.presetSaved', { name: trimmed }),
        variant: 'success'
      })
    } catch (error) {
      pushToast({
        title: t('modelManagement.toast.presetSaveFailure', {
          message: toApiError(error).message
        }),
        variant: 'error'
      })
    } finally {
      setSavingPresetFor(null)
      endWrite()
      void configQuery.refetch()
    }
  }

  const handleApplyPreset = async (endpoint: string, preset: RoutingPreset) => {
    if (!ensureConfig()) return
    if (writingRef.current) return

    setApplyingPreset({ endpoint, name: preset.name })
    beginWrite(endpoint)
    try {
      const response = await modelManagementApi.applyPreset(endpoint, preset.name)
      const updatedConfig = response.config
      setConfig(updatedConfig)
      // Only replace the target endpoint's draft so unsaved route drafts on
      // other endpoints are preserved (the server returns the full config).
      const nextRoutes = deriveRoutesFromConfig(updatedConfig, customEndpoints)
      setRoutesByEndpoint((previous) => ({
        ...previous,
        [endpoint]: nextRoutes[endpoint] ?? []
      }))
      // The server seeds a fresh custom endpoint's defaults when apply creates
      // its routing block; keep the draft in sync (see syncDefaultsDraftAfterWrite).
      syncDefaultsDraftAfterWrite(
        endpoint,
        getSavedDefaultsFromConfig(config!, customEndpoints, endpoint),
        getSavedDefaultsFromConfig(updatedConfig, customEndpoints, endpoint)
      )
      setPresetsByEndpoint(buildPresetsMap(updatedConfig, customEndpoints))
      if (endpoint !== 'anthropic' && endpoint !== 'openai' && endpoint !== 'gemini') {
        await queryClient.invalidateQueries({ queryKey: queryKeys.customEndpoints.all() })
      }
      pushToast({
        title: t('modelManagement.toast.presetApplySuccess', { name: preset.name }),
        variant: 'success'
      })
    } catch (error) {
      pushToast({
        title: t('modelManagement.toast.presetApplyFailure', {
          message: toApiError(error).message
        }),
        variant: 'error'
      })
    } finally {
      setApplyingPreset(null)
      endWrite()
      void configQuery.refetch()
    }
  }

  const handleDeletePreset = async (endpoint: string, preset: RoutingPreset) => {
    if (!ensureConfig()) return
    if (writingRef.current) return

    setDeletingPreset({ endpoint, name: preset.name })
    beginWrite(endpoint)
    try {
      const response = await modelManagementApi.deletePreset(endpoint, preset.name)
      syncPresets(endpoint, response.presets ?? [])
      pushToast({
        title: t('modelManagement.toast.presetDeleteSuccess', { name: preset.name }),
        variant: 'success'
      })
    } catch (error) {
      pushToast({
        title: t('modelManagement.toast.presetDeleteFailure', {
          message: toApiError(error).message
        }),
        variant: 'error'
      })
    } finally {
      setDeletingPreset(null)
      endWrite()
      void configQuery.refetch()
    }
  }

  const handleDeleteEndpoint = async (endpointId: string) => {
    const endpoint = customEndpoints.find((item) => item.id === endpointId)
    if (!endpoint || endpoint.deletable === false) return

    try {
      await customEndpointsApi.delete(endpointId)
      await queryClient.invalidateQueries({ queryKey: queryKeys.customEndpoints.all() })
      // Keep the local config in sync so a subsequent full-config PUT does not
      // resurrect the deleted endpoint from a stale snapshot.
      setConfig((previous) =>
        previous
          ? {
              ...previous,
              customEndpoints: (previous.customEndpoints ?? []).filter((item) => item.id !== endpointId)
            }
          : previous
      )
      void configQuery.refetch()
      pushToast({
        title: t('modelManagement.deleteEndpointSuccess'),
        variant: 'success'
      })
    } catch (error) {
      const apiError = toApiError(error)
      pushToast({
        title: t('modelManagement.deleteEndpointError', { error: apiError.message }),
        variant: 'error'
      })
    }
  }

  const handleAddRoute = (endpoint: string) => {
    setRoutesByEndpoint((previous) => ({
      ...previous,
      [endpoint]: [
        ...(previous[endpoint] || []),
        { id: createEntryId(), source: '', target: '', scope: 'all' as RouteScope }
      ]
    }))
    setRouteError((previous) => ({ ...previous, [endpoint]: null }))
  }

  const handleCompatibilityEnabledChange = async (endpoint: string, enabled: boolean) => {
    if (!ensureConfig()) return
    if (writingRef.current) return

    setSavingCompatibilityPolicy(true)
    beginWrite(endpoint)
    try {
      if (endpoint === 'anthropic' || endpoint === 'openai') {
        const systemEndpoint = endpoint as 'anthropic' | 'openai'
        const currentRouting = config!.endpointRouting ? { ...config!.endpointRouting } : {}
        const currentEndpointRouting = currentRouting[systemEndpoint] ?? {
          defaults: config!.defaults,
          modelRoutes: (systemEndpoint === 'anthropic' ? config!.modelRoutes : {}) ?? {}
        }

        const baseRouting: EndpointRoutingConfig = {
          defaults: currentEndpointRouting.defaults ?? config!.defaults,
          modelRoutes: currentEndpointRouting.modelRoutes ?? {},
          modelRoutesByProtocol: currentEndpointRouting.modelRoutesByProtocol ?? {}
        }

        const nextConfig: GatewayConfig = {
          ...config!,
          endpointRouting: {
            ...currentRouting,
            [systemEndpoint]: enabled
              ? { ...baseRouting, compatibility: { enabled: true } }
              : { ...baseRouting }
          }
        }

        const revision = await gatewayApi.saveConfig(nextConfig)
        setConfig({ ...nextConfig, revision })
      } else {
        const nextEndpoints = [...(config!.customEndpoints ?? [])]
        const endpointIndex = nextEndpoints.findIndex((item) => item.id === endpoint)
        if (endpointIndex === -1) {
          throw new Error(t('modelManagement.toast.endpointNotFound'))
        }

        const customEndpoint = nextEndpoints[endpointIndex]
        const currentRouting = customEndpoint.routing ?? {
          defaults: config!.defaults,
          modelRoutes: {}
        }

        nextEndpoints[endpointIndex] = {
          ...customEndpoint,
          routing: enabled
            ? { ...currentRouting, compatibility: { enabled: true } }
            : {
                defaults: currentRouting.defaults,
                modelRoutes: currentRouting.modelRoutes,
                modelRoutesByProtocol: currentRouting.modelRoutesByProtocol
              }
        }

        const nextConfig: GatewayConfig = {
          ...config!,
          customEndpoints: nextEndpoints
        }

        const revision = await gatewayApi.saveConfig(nextConfig)
        setConfig({ ...nextConfig, revision })
      }

      pushToast({
        title: t('modelManagement.toast.compatibilitySaved', {
          state: enabled
            ? t('common.status.enabled')
            : t('common.status.disabled')
        }),
        variant: 'success'
      })
      void configQuery.refetch()
    } catch (error) {
      const apiError = toApiError(error)
      pushToast({
        title: t('modelManagement.toast.compatibilitySaveFailure', { message: apiError.message }),
        variant: 'error'
      })
    } finally {
      setSavingCompatibilityPolicy(false)
      endWrite()
    }
  }

  const handleAddSuggestion = (endpoint: string, model: string) => {
    setRoutesByEndpoint((previous) => {
      const currentRoutes = previous[endpoint] || []
      // Suggestions add a shared rule; protocol-scoped rules for the same
      // source are a deliberate branch, not a duplicate.
      if (
        currentRoutes.some(
          (entry) => entry.scope === 'all' && entry.source.trim() === model.trim()
        )
      ) {
        return previous
      }
      return {
        ...previous,
        [endpoint]: [
          ...currentRoutes,
          { id: createEntryId(), source: model, target: '', scope: 'all' as RouteScope }
        ]
      }
    })
    setRouteError((previous) => ({ ...previous, [endpoint]: null }))
  }

  const handleRouteChange = (
    endpoint: string,
    id: string,
    field: 'source' | 'target',
    value: string
  ) => {
    setRoutesByEndpoint((previous) => ({
      ...previous,
      [endpoint]: (previous[endpoint] || []).map((entry) =>
        entry.id === id ? { ...entry, [field]: value } : entry
      )
    }))
    setRouteError((previous) => ({ ...previous, [endpoint]: null }))
  }

  const handleRouteScopeChange = (endpoint: string, id: string, scope: RouteScope) => {
    setRoutesByEndpoint((previous) => ({
      ...previous,
      [endpoint]: (previous[endpoint] || []).map((entry) =>
        entry.id === id ? { ...entry, scope } : entry
      )
    }))
    setRouteError((previous) => ({ ...previous, [endpoint]: null }))
  }

  const handleRemoveRoute = (endpoint: string, id: string) => {
    setRoutesByEndpoint((previous) => ({
      ...previous,
      [endpoint]: (previous[endpoint] || []).filter((entry) => entry.id !== id)
    }))
    setRouteError((previous) => ({ ...previous, [endpoint]: null }))
  }

  /** Reorder rules locally via drag-and-drop. Pure local mutation — does not
   *  touch the single-write gate; the new order persists on the next 保存路由,
   *  which serializes the array (insertion order) into the modelRoutes object. */
  const handleReorderRules = (endpoint: string, activeId: string, overId: string) => {
    if (activeId === overId) return
    setRoutesByEndpoint((previous) => {
      const entries = previous[endpoint] || []
      const from = entries.findIndex((entry) => entry.id === activeId)
      const to = entries.findIndex((entry) => entry.id === overId)
      if (from === -1 || to === -1) return previous
      return { ...previous, [endpoint]: arrayMove(entries, from, to) }
    })
    setRouteError((previous) => ({ ...previous, [endpoint]: null }))
  }

  const handleResetRoutes = (endpoint: string) => {
    if (!config) return

    const saved = deriveRoutesFromConfig(config, customEndpoints)[endpoint] ?? []
    setRoutesByEndpoint((previous) => ({
      ...previous,
      [endpoint]: saved.map((entry) => ({ ...entry, id: createEntryId() }))
    }))

    setRouteError((previous) => ({ ...previous, [endpoint]: null }))
  }

  const saveSystemRoutesMutation = useAppMutation<
    { endpoint: 'anthropic' | 'openai' | 'gemini'; nextConfig: GatewayConfig; revision: number },
    { endpoint: 'anthropic' | 'openai' | 'gemini'; nextConfig: GatewayConfig }
  >({
    mutationFn: async (payload) => {
      const revision = await gatewayApi.saveConfig(payload.nextConfig)
      return { ...payload, revision }
    }
  })

  const saveCustomRoutesMutation = useAppMutation<
    { endpoint: string; routing: EndpointRoutingConfig },
    { endpoint: string; routing: EndpointRoutingConfig }
  >({
    mutationFn: async (payload) => {
      await customEndpointsApi.update(payload.endpoint, { routing: payload.routing })
      return payload
    }
  })

  /** Route/preset writes can change an endpoint's saved defaults behind the
   *  draft's back: saving routes (or applying a preset) on a fresh custom
   *  endpoint seeds its routing defaults from the global defaults. If the
   *  draft was pristine (identical to the pre-write saved value), adopt the
   *  newly persisted value so isDefaultsDirtyByEndpoint doesn't report a
   *  phantom edit; a user-edited draft is kept and stays honestly dirty. */
  const syncDefaultsDraftAfterWrite = (
    endpoint: string,
    previousSaved: DefaultsConfig,
    nextSaved: DefaultsConfig
  ) => {
    setDefaultsByEndpoint((previous) => {
      const current = previous[endpoint]
      if (current && JSON.stringify(current) !== JSON.stringify(previousSaved)) return previous
      return { ...previous, [endpoint]: nextSaved }
    })
  }

  const handleSaveRoutes = async (endpoint: string) => {
    if (!ensureConfig()) return
    if (writingRef.current) return

    const currentEntries = routesByEndpoint[endpoint] || []
    // Duplicates are judged per scope: the same source may appear once in the
    // shared map and again in a protocol branch.
    const scopedRoutes: ScopedRouteMaps = { all: {}, anthropic: {}, openai: {}, gemini: {} }
    for (const entry of currentEntries) {
      const source = entry.source.trim()
      const target = entry.target.trim()
      if (!source && !target) {
        continue
      }
      if (!source || !target) {
        setRouteError((previous) => ({
          ...previous,
          [endpoint]: t('settings.validation.routePair')
        }))
        return
      }
      const scope = entry.scope ?? 'all'
      if (scopedRoutes[scope][source]) {
        setRouteError((previous) => ({
          ...previous,
          [endpoint]: t('settings.validation.routeDuplicate', { model: source })
        }))
        return
      }
      const unknownProvider = findUnknownTargetProvider(target)
      if (unknownProvider) {
        setRouteError((previous) => ({
          ...previous,
          [endpoint]: t('settings.validation.routeUnknownProvider', { provider: unknownProvider })
        }))
        return
      }
      scopedRoutes[scope][source] = target
    }
    const modelRoutesByProtocol = {
      anthropic: scopedRoutes.anthropic,
      openai: scopedRoutes.openai,
      gemini: scopedRoutes.gemini
    }

    setRouteError((previous) => ({ ...previous, [endpoint]: null }))
    setSavingRouteFor(endpoint)
    beginWrite(endpoint)

    try {
      const customEndpoint = customEndpoints.find((item) => item.id === endpoint)
      if (customEndpoint) {
        const routing: EndpointRoutingConfig = {
          ...(customEndpoint.routing ?? {}),
          modelRoutes: scopedRoutes.all,
          modelRoutesByProtocol,
          defaults: customEndpoint.routing?.defaults || config!.defaults
        }
        await saveCustomRoutesMutation.mutateAsync({ endpoint, routing })
        setConfig((previous) => {
          if (!previous) return previous
          const nextEndpoints = [...(previous.customEndpoints ?? [])]
          const endpointIndex = nextEndpoints.findIndex((item) => item.id === endpoint)
          if (endpointIndex === -1) return previous
          nextEndpoints[endpointIndex] = {
            ...nextEndpoints[endpointIndex],
            routing
          }
          return {
            ...previous,
            customEndpoints: nextEndpoints
          }
        })
        await queryClient.invalidateQueries({ queryKey: queryKeys.customEndpoints.all() })
        // config still holds the pre-write state here; the server just seeded
        // (or preserved) the endpoint's defaults via routing above.
        syncDefaultsDraftAfterWrite(
          endpoint,
          getSavedDefaultsFromConfig(config!, customEndpoints, endpoint),
          routing.defaults
        )
      } else {
        const nextConfig: GatewayConfig = {
          ...config!,
          endpointRouting: {
            ...(config!.endpointRouting ?? {}),
            [endpoint]: {
              defaults: config!.endpointRouting?.[endpoint as 'anthropic' | 'openai' | 'gemini']?.defaults ?? config!.defaults,
              modelRoutes: scopedRoutes.all,
              modelRoutesByProtocol,
              compatibility: config!.endpointRouting?.[endpoint as 'anthropic' | 'openai' | 'gemini']?.compatibility
            }
          },
          modelRoutes: endpoint === 'anthropic' ? scopedRoutes.all : config!.modelRoutes ?? {}
        }
        const saved = await saveSystemRoutesMutation.mutateAsync({
          endpoint: endpoint as 'anthropic' | 'openai' | 'gemini',
          nextConfig
        })
        setConfig({ ...saved.nextConfig, revision: saved.revision })
      }

      setRoutesByEndpoint((previous) => {
        const existing = previous[endpoint] ?? []
        const idByKey = new Map(
          existing.map((entry) => [`${entry.scope ?? 'all'}:${entry.source.trim()}`, entry.id])
        )
        return {
          ...previous,
          [endpoint]: ROUTE_SCOPES.flatMap((scope) =>
            Object.entries(scopedRoutes[scope]).map(([source, target]) => ({
              id: idByKey.get(`${scope}:${source.trim()}`) ?? createEntryId(),
              source,
              target,
              scope
            }))
          )
        }
      })
      pushToast({
        title: t('modelManagement.toast.routesSaved'),
        variant: 'success'
      })
      void configQuery.refetch()
    } catch (error) {
      pushToast({
        title: t('modelManagement.toast.routesSaveFailure', {
          message: toApiError(error).message
        }),
        variant: 'error'
      })
    } finally {
      setSavingRouteFor(null)
      endWrite()
    }
  }

  return {
    endpointTabs,
    routesByEndpoint,
    setRoutesByEndpoint,
    routeError,
    savingRouteFor,
    presetsByEndpoint,
    presetNameByEndpoint,
    presetErrorByEndpoint,
    savingPresetFor,
    applyingPreset,
    deletingPreset,
    savingCompatibilityPolicy,
    writingEndpoint,
    presetDiffDialog,
    setPresetDiffDialog,
    providerModelOptions,
    targetOptionsForEndpoint,
    isDirtyByEndpoint,
    defaultsByEndpoint,
    isDefaultsDirtyByEndpoint,
    savingDefaultsFor,
    handleDefaultsChange,
    handleSaveDefaults,
    handlePresetNameChange,
    handleSavePreset,
    handleApplyPreset,
    handleDeletePreset,
    handleDeleteEndpoint,
    handleAddRoute,
    handleAddSuggestion,
    handleRouteChange,
    handleRouteScopeChange,
    handleRemoveRoute,
    handleReorderRules,
    handleResetRoutes,
    handleSaveRoutes,
    handleCompatibilityEnabledChange
  }
}

export type RoutingState = ReturnType<typeof useRoutingState>
