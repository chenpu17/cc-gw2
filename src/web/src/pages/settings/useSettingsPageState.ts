import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { useQueryClient } from '@tanstack/react-query'
import { useApiQuery } from '@/hooks/useApiQuery'
import { useAppMutation } from '@/hooks/useAppMutation'
import { useToast } from '@/providers/ToastProvider'
import { gatewayApi } from '@/services/gateway'
import { settingsApi } from '@/services/settings'
import { copyToClipboard } from '@/utils/clipboard'
import { type ApiError, toApiError } from '@/services/api'
import { queryKeys } from '@/services/queryKeys'
import { formatBytes, type DatabaseInfo } from '@/pages/dashboard/types'
import type { ConfigInfoResponse, GatewayConfig, WebAuthStatusResponse } from '@/types/providers'
import {
  billingOverrideRowHasContent,
  deriveAuthFormState,
  deriveBillingFormState,
  deriveFormState,
  serializeBillingForm,
  SETTINGS_SECTIONS,
  type AuthFormErrors,
  type AuthFormState,
  type BillingFormErrors,
  type BillingFormState,
  type FormErrors,
  type FormState,
  type LogLevel,
  type SettingsSaveFailures,
  type SettingsSaveResult,
  type SettingsSectionDirty
} from './shared'

export function useSettingsPageState() {
  const { t } = useTranslation()
  const { pushToast } = useToast()
  const queryClient = useQueryClient()
  const [activeSection, setActiveSection] = useState<string>(SETTINGS_SECTIONS[0].id)
  const sectionRefs = useRef<Map<string, HTMLElement>>(new Map())

  const handleSectionClick = useCallback((id: string) => {
    const element = sectionRefs.current.get(id)
    if (element) {
      element.scrollIntoView({ behavior: 'smooth', block: 'start' })
    }
  }, [])

  const setSectionRef = useCallback(
    (id: string) => (element: HTMLElement | null) => {
      if (element) {
        sectionRefs.current.set(id, element)
      } else {
        sectionRefs.current.delete(id)
      }
    },
    []
  )

  const configQuery = useApiQuery<ConfigInfoResponse, ApiError>(
    queryKeys.config.info(),
    gatewayApi.configInfoRequest()
  )
  const authQuery = useApiQuery<WebAuthStatusResponse, ApiError>(
    queryKeys.auth.web(),
    settingsApi.authStatusRequest()
  )

  const saveAuthMutation = useAppMutation<
    { auth?: WebAuthStatusResponse },
    { enabled: boolean; username?: string; password?: string }
  >({
    mutationFn: settingsApi.saveWebAuth,
    successToast: () => ({ title: t('settings.auth.toast.success') }),
    errorToast: (error) => ({ title: t('settings.auth.toast.failure', { message: error.message }) }),
    invalidateKeys: [queryKeys.auth.web(), queryKeys.config.info()]
  })

  const cleanupLogsMutation = useAppMutation({
    mutationFn: settingsApi.cleanupLogs,
    successToast: (data) => ({
      title:
        data.deleted > 0
          ? t('settings.toast.cleanupSuccess', { count: data.deleted })
          : t('settings.toast.cleanupNone')
    }),
    errorToast: (error) => ({
      title: t('settings.toast.cleanupFailure', { message: error.message })
    }),
    // Retention delete affects the log list, the dashboard summary's recent
    // requests, and db size — bust those caches so the UI doesn't show stale
    // counts until the next poll.
    invalidateKeys: [['logs'], ['dashboard'], ['db']]
  })

  const clearLogsMutation = useAppMutation({
    mutationFn: settingsApi.clearLogs,
    successToast: (data) => ({
      title: t('settings.toast.clearAllSuccess', {
        logs: data.deleted,
        metrics: data.metricsCleared
      })
    }),
    errorToast: (error) => ({
      title: t('settings.toast.clearAllFailure', { message: error.message })
    }),
    // Clears request_logs AND daily_metrics, so every dependent view is stale.
    invalidateKeys: [['logs'], ['stats'], ['dashboard'], ['db']]
  })

  const dbInfoQuery = useApiQuery<DatabaseInfo>(queryKeys.db.info(), {
    url: '/api/db/info',
    method: 'GET'
  })

  const compactDbMutation = useAppMutation({
    mutationFn: settingsApi.compactDb,
    successToast: () => ({
      title: t('settings.toast.compactSuccess.title'),
      description: t('settings.toast.compactSuccess.desc')
    }),
    errorToast: (error) => ({
      title: t('settings.toast.compactFailure', { message: error.message })
    }),
    // VACUUM reclaims file space — refresh this size readout and the dashboard's.
    invalidateKeys: [queryKeys.db.info(), ['dashboard']]
  })

  const [config, setConfig] = useState<GatewayConfig | null>(null)
  const [configPath, setConfigPath] = useState('')
  const [form, setForm] = useState<FormState>({
    logRetentionDays: '',
    logExportTimeoutSeconds: '60',
    storeRequestPayloads: false,
    storeResponsePayloads: false,
    logLevel: 'info',
    bodyLimitMb: '10',
    enableRoutingFallback: false,
    httpEnabled: true,
    httpPort: '4100',
    httpHost: '127.0.0.1',
    httpsEnabled: false,
    httpsPort: '4443',
    httpsHost: '127.0.0.1',
    httpsKeyPath: '',
    httpsCertPath: '',
    httpsCaPath: ''
  })
  const [errors, setErrors] = useState<FormErrors>({})
  const [saving, setSaving] = useState(false)
  const [cleaning, setCleaning] = useState(false)
  const [clearingAll, setClearingAll] = useState(false)
  const [confirmCleanupOpen, setConfirmCleanupOpen] = useState(false)
  const [confirmClearAllOpen, setConfirmClearAllOpen] = useState(false)
  const [authSettings, setAuthSettings] = useState<WebAuthStatusResponse | null>(null)
  const [authForm, setAuthForm] = useState<AuthFormState>({
    enabled: false,
    username: '',
    password: '',
    confirmPassword: ''
  })
  const [authErrors, setAuthErrors] = useState<AuthFormErrors>({})
  const [savingAuth, setSavingAuth] = useState(false)
  // Per-save-task failures. A single config request saves basics, protocol and
  // billing together, so a failure marks every section that depends on it.
  const [saveFailures, setSaveFailures] = useState<SettingsSaveFailures>({
    config: false,
    auth: false
  })
  const [billingForm, setBillingForm] = useState<BillingFormState>({
    displayCurrency: 'CNY',
    usdCnyRate: '7.2',
    overrides: [{ key: '', currency: 'CNY', input: '', output: '', cacheRead: '', cacheCreation: '', label: '' }]
  })
  const [billingErrors, setBillingErrors] = useState<BillingFormErrors>({})

  const defaultsSummary = useMemo(() => {
    if (!config?.defaults) return null

    const mappings: string[] = []
    if (config.defaults.completion) mappings.push(t('settings.defaults.completion', { model: config.defaults.completion }))
    if (config.defaults.reasoning) mappings.push(t('settings.defaults.reasoning', { model: config.defaults.reasoning }))
    if (config.defaults.background) mappings.push(t('settings.defaults.background', { model: config.defaults.background }))
    return mappings.length > 0 ? mappings.join(' ｜ ') : t('settings.defaults.none')
  }, [config, t])

  const protocolSummaryLabel = useMemo(() => {
    if (form.httpEnabled && form.httpsEnabled) return t('settings.overview.values.httpAndHttps')
    if (form.httpsEnabled) return t('settings.overview.values.httpsOnly')
    return t('settings.overview.values.httpOnly')
  }, [form.httpEnabled, form.httpsEnabled, t])

  const needsPassword = useMemo(() => {
    if (!authForm.enabled) return false
    if (!authSettings?.hasPassword) return true
    return authForm.username.trim() !== (authSettings.username ?? '')
  }, [authForm.enabled, authForm.username, authSettings])

  const initialForm = useMemo(() => (config ? deriveFormState(config) : null), [config])
  const isConfigDirty = useMemo(
    () => (initialForm ? JSON.stringify(form) !== JSON.stringify(initialForm) : false),
    [form, initialForm]
  )
  const isBasicsDirty = useMemo(() => {
    if (!initialForm) return false
    const basicsFields: Array<keyof FormState> = [
      'logRetentionDays',
      'logExportTimeoutSeconds',
      'storeRequestPayloads',
      'storeResponsePayloads',
      'logLevel',
      'bodyLimitMb',
      'enableRoutingFallback'
    ]
    return basicsFields.some((field) => form[field] !== initialForm[field])
  }, [form, initialForm])
  const initialAuthForm = useMemo(
    () => (authSettings ? deriveAuthFormState(authSettings) : null),
    [authSettings]
  )
  const isAuthDirty = useMemo(
    () => (initialAuthForm ? JSON.stringify(authForm) !== JSON.stringify(initialAuthForm) : false),
    [authForm, initialAuthForm]
  )
  const initialBillingForm = useMemo(
    () => (config ? deriveBillingFormState(config) : null),
    [config]
  )
  const isBillingDirty = useMemo(
    () =>
      initialBillingForm
        ? JSON.stringify(billingForm) !== JSON.stringify(initialBillingForm)
        : false,
    [billingForm, initialBillingForm]
  )
  const protocolChangesPending = useMemo(() => {
    if (!initialForm) return false

    const protocolFields: Array<keyof FormState> = [
      'httpEnabled',
      'httpPort',
      'httpHost',
      'httpsEnabled',
      'httpsPort',
      'httpsHost',
      'httpsKeyPath',
      'httpsCertPath',
      'httpsCaPath'
    ]

    return protocolFields.some((field) => form[field] !== initialForm[field])
  }, [form, initialForm])

  const sectionDirty = useMemo<SettingsSectionDirty>(
    () => ({
      'section-basics': isBasicsDirty,
      'section-protocol': protocolChangesPending,
      'section-security': isAuthDirty,
      'section-billing': isBillingDirty
    }),
    [isAuthDirty, isBasicsDirty, isBillingDirty, protocolChangesPending]
  )

  // A failed marker describes the draft that failed; editing it again turns it
  // back into an ordinary unsaved change.
  useEffect(() => {
    setSaveFailures((previous) =>
      previous.config ? { ...previous, config: false } : previous
    )
  }, [form, billingForm])
  useEffect(() => {
    setSaveFailures((previous) =>
      previous.auth ? { ...previous, auth: false } : previous
    )
  }, [authForm])

  useEffect(() => {
    if (!configQuery.data) return
    setConfig(configQuery.data.config)
    setConfigPath(configQuery.data.path)
    setForm(deriveFormState(configQuery.data.config))
    setBillingForm(deriveBillingFormState(configQuery.data.config))
    setBillingErrors({})
  }, [configQuery.data])

  useEffect(() => {
    if (!authQuery.data) return
    setAuthSettings(authQuery.data)
    setAuthForm(deriveAuthFormState(authQuery.data))
    setAuthErrors({})
  }, [authQuery.data])

  useEffect(() => {
    if (!configQuery.isError || !configQuery.error) return
    pushToast({
      title: t('settings.toast.loadFailure', { message: configQuery.error.message }),
      variant: 'error'
    })
  }, [configQuery.error, configQuery.isError, pushToast, t])

  useEffect(() => {
    if (!authQuery.isError || !authQuery.error) return
    pushToast({
      title: t('settings.toast.authLoadFailure', { message: authQuery.error.message }),
      variant: 'error'
    })
  }, [authQuery.error, authQuery.isError, pushToast, t])

  const handleInputChange = useCallback(
    (field: 'logRetentionDays' | 'logExportTimeoutSeconds' | 'bodyLimitMb') =>
      (value: string) => {
        setForm((previous) => ({ ...previous, [field]: value }))
      },
    []
  )

  const validate = useCallback((): boolean => {
    const nextErrors: FormErrors = {}

    if (!form.httpEnabled && !form.httpsEnabled) {
      nextErrors.protocol = t('settings.validation.protocolRequired')
    }

    // The listen-port field stays visible (and is persisted) even when HTTP is
    // disabled, so validate it unconditionally — otherwise an HTTPS-only save
    // can persist http.port = 0 and later bind an ephemeral port.
    const httpPortValue = Number(form.httpPort)
    if (!Number.isFinite(httpPortValue) || httpPortValue < 1 || httpPortValue > 65535) {
      nextErrors.httpPort = t('settings.validation.httpPort')
    }

    if (form.httpsEnabled) {
      const httpsPortValue = Number(form.httpsPort)
      if (!Number.isFinite(httpsPortValue) || httpsPortValue < 1 || httpsPortValue > 65535) {
        nextErrors.httpsPort = t('settings.validation.httpsPort')
      }

      if (!form.httpsKeyPath || !form.httpsCertPath) {
        nextErrors.protocol = t('settings.validation.httpsCertificate')
      }
    }

    const retentionValue = Number(form.logRetentionDays)
    if (!Number.isFinite(retentionValue) || retentionValue < 1 || retentionValue > 365) {
      nextErrors.logRetentionDays = t('settings.validation.retention')
    }
    const logExportTimeoutValue = Number(form.logExportTimeoutSeconds)
    if (!Number.isFinite(logExportTimeoutValue) || logExportTimeoutValue < 5 || logExportTimeoutValue > 600) {
      nextErrors.logExportTimeoutSeconds = t('settings.validation.logExportTimeout')
    }
    const bodyLimitValue = Number(form.bodyLimitMb)
    if (!Number.isFinite(bodyLimitValue) || bodyLimitValue < 1 || bodyLimitValue > 2048) {
      nextErrors.bodyLimitMb = t('settings.validation.bodyLimit')
    }

    setErrors(nextErrors)
    return Object.keys(nextErrors).length === 0
  }, [form, t])

  const validateAuth = useCallback((): boolean => {
    const nextErrors: AuthFormErrors = {}
    const usernameValue = authForm.username.trim()
    const usernameChanged = authSettings ? usernameValue !== (authSettings.username ?? '') : true
    const nextNeedsPassword = authForm.enabled && (!authSettings?.hasPassword || usernameChanged)

    if (authForm.enabled && !usernameValue) {
      nextErrors.username = t('settings.auth.validation.username')
    }
    if (authForm.password && authForm.password.length < 6) {
      nextErrors.password = t('settings.auth.validation.minLength')
    }
    if (nextNeedsPassword && !authForm.password) {
      nextErrors.password = t('settings.auth.validation.passwordRequired')
    }
    if (authForm.password || authForm.confirmPassword) {
      if (authForm.password !== authForm.confirmPassword) {
        nextErrors.confirmPassword = t('settings.auth.validation.confirmMismatch')
      }
    }

    setAuthErrors(nextErrors)
    return Object.keys(nextErrors).length === 0
  }, [authForm, authSettings, t])

  const validateBilling = useCallback((): boolean => {
    const nextErrors: BillingFormErrors = {}
    const rate = Number(billingForm.usdCnyRate)
    if (!Number.isFinite(rate) || rate <= 0 || rate > 10_000) {
      nextErrors.usdCnyRate = t('billing.validation.rate')
    }
    nextErrors.overrides = billingForm.overrides.map((row) => {
      if (!billingOverrideRowHasContent(row)) return undefined
      const rowErrors: { key?: string; prices?: string } = {}
      if (!row.key.trim()) {
        rowErrors.key = t('billing.validation.keyRequired')
      } else {
        // 与后端一致：键 = model-id 或 providerId:modelId，按**首个**冒号
        // 分隔 —— modelId 本身可含冒号（如 anthropic/claude-3-7-sonnet:beta），
        // 只禁止空 provider 段或空 model 段，不能按冒号总数判非法。
        const key = row.key.trim()
        const colon = key.indexOf(':')
        if (colon === 0 || colon === key.length - 1) {
          rowErrors.key = t('billing.validation.keyFormat')
        }
      }
      const prices = [row.input, row.output, row.cacheRead, row.cacheCreation]
      if (prices.some((value) => value.trim() !== '' && (!Number.isFinite(Number(value)) || Number(value) < 0))) {
        rowErrors.prices = t('billing.validation.prices')
      }
      return Object.keys(rowErrors).length > 0 ? rowErrors : undefined
    })
    const hasRowErrors = nextErrors.overrides.some(Boolean)
    setBillingErrors(nextErrors)
    return !nextErrors.usdCnyRate && !hasRowErrors
  }, [billingForm, t])

  const handleSave = useCallback(async (): Promise<SettingsSaveResult> => {
    if (!config) {
      pushToast({ title: t('settings.toast.loadFailure', { message: t('settings.toast.missingConfig') }), variant: 'error' })
      setSaveFailures((previous) => ({ ...previous, config: true }))
      return 'failed'
    }
    if (!validate()) {
      setSaveFailures((previous) => ({ ...previous, config: true }))
      return 'invalid'
    }
    if (!validateBilling()) {
      setSaveFailures((previous) => ({ ...previous, config: true }))
      return 'invalid'
    }

    setSaving(true)
    try {
      const retentionValue = Number(form.logRetentionDays)
      const logExportTimeoutValue = Number(form.logExportTimeoutSeconds)
      const bodyLimitValue = Number(form.bodyLimitMb)

      const nextConfig: GatewayConfig = {
        ...config,
        http: {
          enabled: form.httpEnabled,
          port: Number(form.httpPort),
          host: form.httpHost.trim() || '127.0.0.1'
        },
        https: {
          enabled: form.httpsEnabled,
          port: Number(form.httpsPort),
          host: form.httpsHost.trim() || '127.0.0.1',
          keyPath: form.httpsKeyPath.trim(),
          certPath: form.httpsCertPath.trim(),
          caPath: form.httpsCaPath.trim() || undefined
        },
        // Root port/host are legacy compatibility mirrors of the effective
        // HTTP listener; the server binds from http.* only.
        port: Number(form.httpPort),
        host: form.httpHost.trim() || undefined,
        logRetentionDays: retentionValue,
        logExportTimeoutSeconds: Math.min(Math.max(Math.round(logExportTimeoutValue), 5), 600),
        storeRequestPayloads: form.storeRequestPayloads,
        storeResponsePayloads: form.storeResponsePayloads,
        logLevel: form.logLevel,
        bodyLimit: Math.max(1, Math.floor(bodyLimitValue * 1024 * 1024)),
        enableRoutingFallback: form.enableRoutingFallback,
        // Only rewrite billing when it was actually edited — an untouched
        // config keeps its original billing block (or absence of one).
        ...(isBillingDirty ? { billing: serializeBillingForm(billingForm) } : {})
      }
      delete (nextConfig as GatewayConfig & { requestLogging?: boolean }).requestLogging
      delete (nextConfig as GatewayConfig & { responseLogging?: boolean }).responseLogging

      const payload = { ...nextConfig } as GatewayConfig & { webAuth?: never }
      delete payload.webAuth
      const revision = await gatewayApi.saveConfig(payload)
      setConfig({ ...nextConfig, webAuth: config.webAuth, revision })
      // Clear the saved draft immediately instead of waiting for the refetch.
      // Otherwise the route blocker still reports unsaved billing changes and
      // intercepts SPA navigation right after a successful save.
      setBillingForm(deriveBillingFormState({ ...nextConfig, webAuth: config.webAuth }))
      setBillingErrors({})

      const normalizeOptionalPath = (value?: string) => value?.trim() || undefined
      const previousRootPort = config.port ?? config.http?.port ?? 4100
      const nextRootPort = nextConfig.port ?? nextConfig.http?.port ?? 4100
      const previousRootHost = config.host?.trim() || config.http?.host?.trim() || '127.0.0.1'
      const nextRootHost = nextConfig.host?.trim() || nextConfig.http?.host?.trim() || '127.0.0.1'
      const protocolChanged =
        previousRootPort !== nextRootPort ||
        previousRootHost !== nextRootHost ||
        config.http?.enabled !== nextConfig.http?.enabled ||
        config.http?.port !== nextConfig.http?.port ||
        (config.http?.host ?? config.host ?? '127.0.0.1') !== (nextConfig.http?.host ?? nextConfig.host ?? '127.0.0.1') ||
        config.https?.enabled !== nextConfig.https?.enabled ||
        config.https?.port !== nextConfig.https?.port ||
        (config.https?.host ?? config.host ?? '127.0.0.1') !== (nextConfig.https?.host ?? nextConfig.host ?? '127.0.0.1') ||
        config.https?.keyPath !== nextConfig.https?.keyPath ||
        config.https?.certPath !== nextConfig.https?.certPath ||
        normalizeOptionalPath(config.https?.caPath) !== normalizeOptionalPath(nextConfig.https?.caPath)

      pushToast({
        title: protocolChanged ? t('settings.toast.protocolRestartRequired') : t('settings.toast.saveSuccess'),
        variant: 'success'
      })
      // Billing changes re-price dashboards/logs/logs-export at query time —
      // bust every stats-bearing cache so new numbers show immediately.
      // api-keys usage carries costs too and lives in its own namespace.
      if (isBillingDirty) {
        void queryClient.invalidateQueries({ queryKey: ['stats'] })
        void queryClient.invalidateQueries({ queryKey: ['dashboard'] })
        void queryClient.invalidateQueries({ queryKey: ['logs'] })
        void queryClient.invalidateQueries({ queryKey: ['billing'] })
        void queryClient.invalidateQueries({ queryKey: ['api-keys'] })
      }
      void configQuery.refetch()
      setSaveFailures((previous) => ({ ...previous, config: false }))
      return 'saved'
    } catch (error) {
      pushToast({
        title: t('settings.toast.saveFailure', { message: toApiError(error).message }),
        variant: 'error'
      })
      setSaveFailures((previous) => ({ ...previous, config: true }))
      return 'failed'
    } finally {
      setSaving(false)
    }
  }, [billingForm, config, configQuery, form, isBillingDirty, pushToast, queryClient, t, validate, validateBilling])

  const handleReset = useCallback(() => {
    if (!config) return
    setForm(deriveFormState(config))
    setBillingForm(deriveBillingFormState(config))
    setErrors({})
    setBillingErrors({})
    setSaveFailures((previous) => ({ ...previous, config: false }))
  }, [config])

  const handleAuthSave = useCallback(async (): Promise<SettingsSaveResult> => {
    if (!validateAuth()) {
      setSaveFailures((previous) => ({ ...previous, auth: true }))
      return 'invalid'
    }

    setSavingAuth(true)
    try {
      const payload: { enabled: boolean; username?: string; password?: string } = {
        enabled: authForm.enabled,
        username: authForm.username.trim() || undefined
      }
      if (authForm.password) {
        payload.password = authForm.password
      }
      const response = await saveAuthMutation.mutateAsync(payload)
      if (response.auth) {
        setAuthSettings(response.auth)
        setAuthForm({
          enabled: response.auth.enabled,
          username: response.auth.username ?? '',
          password: '',
          confirmPassword: ''
        })
        setAuthErrors({})
      }
      void authQuery.refetch()
      setSaveFailures((previous) => ({ ...previous, auth: false }))
      return 'saved'
    } catch {
      setSaveFailures((previous) => ({ ...previous, auth: true }))
      return 'failed'
    } finally {
      setSavingAuth(false)
    }
  }, [authForm, authQuery, saveAuthMutation, validateAuth])

  const handleAuthReset = useCallback(() => {
    if (!authSettings) return
    setAuthForm(deriveAuthFormState(authSettings))
    setAuthErrors({})
    setSaveFailures((previous) => ({ ...previous, auth: false }))
  }, [authSettings])

  const handleSaveAll = useCallback(async () => {
    const configNeeded = isConfigDirty || isBillingDirty
    const authNeeded = isAuthDirty
    if (!configNeeded && !authNeeded) return

    const configResult = configNeeded ? await handleSave() : 'skipped'
    const authResult = authNeeded ? await handleAuthSave() : 'skipped'
    const configFailed = configResult === 'failed' || configResult === 'invalid'
    const authFailed = authResult === 'failed' || authResult === 'invalid'

    // Saving is intentionally per task: a rejected billing draft must not stop
    // access-security changes from being applied. Say so instead of letting a
    // lone success toast imply that everything was saved.
    const partialSave = configNeeded && authNeeded && configFailed !== authFailed
    if (partialSave) {
      pushToast({
        title: t('settings.toast.partialSave', {
          failed: t(configFailed ? 'settings.saveTasks.config' : 'settings.saveTasks.auth'),
          saved: t(configFailed ? 'settings.saveTasks.auth' : 'settings.saveTasks.config')
        }),
        variant: 'error'
      })
      return
    }
    if (!partialSave && (configResult === 'invalid' || authResult === 'invalid')) {
      pushToast({ title: t('settings.toast.saveAllFailure'), variant: 'error' })
    }
  }, [handleAuthSave, handleSave, isAuthDirty, isBillingDirty, isConfigDirty, pushToast, t])

  const handleResetAll = useCallback(() => {
    handleReset()
    handleAuthReset()
  }, [handleAuthReset, handleReset])

  const handleCopyPath = useCallback(async () => {
    if (!configPath) {
      pushToast({ title: t('settings.toast.copyFailure', { message: t('settings.file.unknown') }), variant: 'error' })
      return
    }

    try {
      await copyToClipboard(configPath)
      pushToast({ title: t('settings.toast.copySuccess'), variant: 'success' })
    } catch (error) {
      pushToast({
        title: t('settings.toast.copyFailure', { message: error instanceof Error ? error.message : 'unknown' }),
        variant: 'error'
      })
    }
  }, [configPath, pushToast, t])

  const handleCleanupLogs = useCallback(async () => {
    setCleaning(true)
    try {
      await cleanupLogsMutation.mutateAsync()
    } catch {
    } finally {
      setCleaning(false)
    }
  }, [cleanupLogsMutation])

  const handleClearAllLogs = useCallback(async () => {
    setClearingAll(true)
    try {
      await clearLogsMutation.mutateAsync()
    } catch {
    } finally {
      setClearingAll(false)
    }
  }, [clearLogsMutation])

  const dbSizeDisplay = dbInfoQuery.data
    ? formatBytes(dbInfoQuery.data.totalBytes ?? dbInfoQuery.data.sizeBytes)
    : '-'

  const isLoading = configQuery.isPending || (!config && configQuery.isFetching)

  useEffect(() => {
    if (isLoading) return

    const elements = Array.from(sectionRefs.current.values())
    if (elements.length === 0) return

    const observer = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          if (entry.isIntersecting) {
            setActiveSection(entry.target.id)
            break
          }
        }
      },
      { rootMargin: '-80px 0px -60% 0px', threshold: 0 }
    )

    for (const element of elements) {
      observer.observe(element)
    }

    return () => observer.disconnect()
  }, [isLoading])

  return {
    activeSection,
    authErrors,
    authForm,
    authQuery,
    authSettings,
    billingErrors,
    billingForm,
    clearingAll,
    cleaning,
    compacting: compactDbMutation.isPending,
    config,
    configPath,
    configQuery,
    confirmCleanupOpen,
    confirmClearAllOpen,
    dbSizeDisplay,
    defaultsSummary,
    errors,
    form,
    handleAuthReset,
    handleAuthSave,
    handleCleanupLogs,
    handleClearAllLogs,
    handleCompact: compactDbMutation.mutate,
    handleCopyPath,
    handleInputChange,
    handleReset,
    handleResetAll,
    handleSave,
    handleSaveAll,
    handleSectionClick,
    isAuthDirty,
    isBillingDirty,
    isConfigDirty,
    isLoading,
    needsPassword,
    protocolSummaryLabel,
    protocolChangesPending,
    saveFailures,
    saving,
    savingAuth,
    sectionDirty,
    sectionRefs,
    setAuthForm,
    setConfirmCleanupOpen,
    setConfirmClearAllOpen,
    setErrors,
    setForm,
    setBillingForm,
    setSectionRef,
    t
  }
}
