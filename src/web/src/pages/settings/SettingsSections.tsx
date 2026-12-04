import type { Dispatch, Ref, SetStateAction } from 'react'
import { useMemo, useState } from 'react'
import { AlertCircle, Copy, Plus, Shield, Trash2 } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { Card, CardContent } from '@/components/ui/card'
import { Switch } from '@/components/ui/switch'
import { Disclosure } from '@/components/ui/disclosure'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue
} from '@/components/ui/select'
import { useApiQuery } from '@/hooks/useApiQuery'
import { billingApi, type BillingPricesResponse } from '@/services/billing'
import { queryKeys } from '@/services/queryKeys'
import { PageLoadingState } from '@/components/PageState'
import { cn } from '@/lib/utils'
import type { ApiError } from '@/services/api'
import { LOG_LEVEL_OPTIONS, SETTINGS_SECTIONS, isLoopbackHost, type AuthFormErrors, type AuthFormState, type BillingFormErrors, type BillingFormState, type FormErrors, type FormState, type LogLevel, type SettingsSaveFailures, type SettingsSectionDirty } from './shared'

export function SettingsSectionNav({
  activeSection,
  dirtySections,
  saveFailures,
  onSelectSection
}: {
  activeSection: string
  dirtySections: SettingsSectionDirty
  saveFailures: SettingsSaveFailures
  onSelectSection: (id: string) => void
}) {
  const { t } = useTranslation()

  const sectionState = (section: (typeof SETTINGS_SECTIONS)[number]) => {
    const dirty = Boolean(dirtySections[section.id])
    // A failed marker only makes sense on a section that still has an unsaved
    // edit; untouched sections sharing the same save request stay neutral.
    const failed = Boolean(section.saveTask && saveFailures[section.saveTask] && dirty)
    return { dirty, failed }
  }

  return (
    <>
      <nav className="hidden xl:block">
        <Card className="sticky top-20 p-3.5">
          <p className="mb-2.5 px-2 text-[10px] font-semibold uppercase tracking-wider text-muted-foreground">
            {t('settings.sections.jump')}
          </p>
          <div className="space-y-1.5">
            {SETTINGS_SECTIONS.map((section, index) => {
              const previous = SETTINGS_SECTIONS[index - 1]
              const startsGroup = !previous || previous.groupKey !== section.groupKey
              const { dirty, failed } = sectionState(section)
              return (
                <div key={section.id} className="space-y-1.5">
                  {startsGroup ? (
                    <p
                      className={cn(
                        'px-2 text-[10px] font-semibold uppercase tracking-wider text-muted-foreground/80',
                        index === 0 ? 'mb-1' : 'mb-1 mt-3'
                      )}
                    >
                      {t(`settings.sectionGroups.${section.groupKey}`)}
                    </p>
                  ) : null}
                  <button
                    type="button"
                    onClick={() => onSelectSection(section.id)}
                    className={cn(
                      'flex w-full items-center gap-2.5 rounded-lg px-3 py-2 text-left text-sm font-semibold transition-all duration-200',
                      activeSection === section.id
                        ? 'bg-secondary text-foreground'
                        : 'text-muted-foreground hover:text-foreground'
                    )}
                  >
                    <span className={cn(
                      'flex h-7 w-7 items-center justify-center rounded-lg text-[11px] font-semibold',
                      activeSection === section.id
                        ? 'bg-foreground text-background'
                        : 'bg-secondary text-muted-foreground'
                    )}
                    >
                      {index + 1}
                    </span>
                    <span className="min-w-0 flex-1 truncate">{t(section.labelKey)}</span>
                    {failed ? (
                      <AlertCircle
                        data-testid={`settings-nav-failed-${section.id}`}
                        aria-label={t('settings.sections.saveFailedBadge')}
                        className="h-3.5 w-3.5 shrink-0 text-destructive"
                      />
                    ) : dirty ? (
                      <span
                        data-testid={`settings-nav-dirty-${section.id}`}
                        role="img"
                        aria-label={t('settings.sections.unsavedBadge')}
                        className="h-1.5 w-1.5 shrink-0 rounded-full bg-warning"
                      />
                    ) : null}
                  </button>
                </div>
              )
            })}
          </div>
        </Card>
      </nav>

      <div className="min-w-0 xl:hidden">
        <div className="overflow-x-auto pb-1">
          <div className="flex w-max gap-2 px-1">
          {SETTINGS_SECTIONS.map((section, index) => {
            const { dirty, failed } = sectionState(section)
            return (
              <div key={section.id} className="flex items-center gap-2">
                {index > 0 && SETTINGS_SECTIONS[index - 1].groupKey !== section.groupKey ? (
                  <span aria-hidden className="h-6 w-px bg-border" />
                ) : null}
                <button
                  type="button"
                  onClick={() => onSelectSection(section.id)}
                  className={cn(
                    'inline-flex items-center gap-1.5 rounded-lg px-4 py-2 text-xs font-semibold transition-all duration-150',
                    activeSection === section.id
                      ? 'bg-secondary text-foreground font-medium'
                      : 'text-muted-foreground hover:text-foreground hover:bg-secondary/50'
                  )}
                >
                  {t(section.labelKey)}
                  {failed ? (
                    <AlertCircle
                      data-testid={`settings-nav-failed-${section.id}`}
                      aria-label={t('settings.sections.saveFailedBadge')}
                      className="h-3 w-3 text-destructive"
                    />
                  ) : dirty ? (
                    <span
                      data-testid={`settings-nav-dirty-${section.id}`}
                      role="img"
                      aria-label={t('settings.sections.unsavedBadge')}
                      className="h-1.5 w-1.5 rounded-full bg-warning"
                    />
                  ) : null}
                </button>
              </div>
            )
          })}
          </div>
        </div>
      </div>
    </>
  )
}

export function BasicsSection({
  defaultsSummary,
  errors,
  form,
  onInputChange,
  onSetForm,
  sectionRef
}: {
  defaultsSummary: string | null
  errors: FormErrors
  form: FormState
  onInputChange: (field: 'logRetentionDays' | 'logExportTimeoutSeconds' | 'bodyLimitMb') => (value: string) => void
  onSetForm: Dispatch<SetStateAction<FormState>>
  sectionRef?: Ref<HTMLDivElement>
}) {
  const { t } = useTranslation()

  return (
    <Card
      id="section-basics"
      ref={sectionRef}
      className="bg-card shadow-[var(--surface-shadow)]"
    >
      <CardContent className="pt-6">
        {/* Title only: this card is the page, so its description was the page
            subtitle repeated 60px below itself. */}
        <h3 className="mb-4 text-sm font-semibold">{t('settings.sections.basics')}</h3>
        <div className="grid gap-5 md:grid-cols-2">
          <div className="space-y-2">
            <Label>{t('settings.fields.port')}</Label>
            {/* The HTTP listener is the only real listener; this field edits
                http.port. The old root `port` was a dead duplicate that the
                server never read. */}
            <Input type="number" min={1} max={65535} value={form.httpPort} data-visual-volatile="text" onChange={(e) => onSetForm((previous) => ({ ...previous, httpPort: e.target.value }))} aria-invalid={Boolean(errors.httpPort)} />
            {errors.httpPort ? <p className="text-xs text-destructive">{errors.httpPort}</p> : null}
          </div>

          <div className="space-y-2">
            <Label>{t('settings.fields.host')}</Label>
            <Input value={form.httpHost} onChange={(e) => onSetForm((previous) => ({ ...previous, httpHost: e.target.value }))} placeholder={t('settings.fields.hostPlaceholder')} />
          </div>

          <div className="space-y-2">
            <Label>{t('settings.fields.retention')}</Label>
            <Input type="number" min={1} max={365} value={form.logRetentionDays} onChange={(e) => onInputChange('logRetentionDays')(e.target.value)} aria-invalid={Boolean(errors.logRetentionDays)} />
            {errors.logRetentionDays ? <p className="text-xs text-destructive">{errors.logRetentionDays}</p> : null}
          </div>

          <div className="space-y-2">
            <Label>{t('settings.fields.logExportTimeout')}</Label>
            <Input type="number" min={5} max={600} value={form.logExportTimeoutSeconds} onChange={(e) => onInputChange('logExportTimeoutSeconds')(e.target.value)} aria-invalid={Boolean(errors.logExportTimeoutSeconds)} />
            <p className="text-xs text-muted-foreground">{t('settings.fields.logExportTimeoutHint')}</p>
            {errors.logExportTimeoutSeconds ? <p className="text-xs text-destructive">{errors.logExportTimeoutSeconds}</p> : null}
          </div>

          <div className="space-y-2">
            <Label>{t('settings.fields.bodyLimit')}</Label>
            <Input type="number" min={1} max={2048} value={form.bodyLimitMb} onChange={(e) => onInputChange('bodyLimitMb')(e.target.value)} aria-invalid={Boolean(errors.bodyLimitMb)} />
            <p className="text-xs text-muted-foreground">{t('settings.fields.bodyLimitHint')}</p>
            {errors.bodyLimitMb ? <p className="text-xs text-destructive">{errors.bodyLimitMb}</p> : null}
          </div>

          <div className="space-y-2">
            <Label>{t('settings.fields.logLevel')}</Label>
            <Select value={form.logLevel} onValueChange={(value) => onSetForm((previous) => ({ ...previous, logLevel: value as LogLevel }))}>
              <SelectTrigger>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {LOG_LEVEL_OPTIONS.map((option) => (
                  <SelectItem key={option.value} value={option.value}>
                    {t(`settings.fields.logLevelOption.${option.labelKey}`)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>

          <div className="grid gap-4 md:col-span-2 sm:grid-cols-2">
            <ToggleCard
              label={t('settings.fields.storeRequestPayloads')}
              hint={t('settings.fields.storeRequestPayloadsHint')}
              checked={form.storeRequestPayloads}
              onCheckedChange={(checked) => onSetForm((previous) => ({ ...previous, storeRequestPayloads: checked }))}
            />
            <ToggleCard
              label={t('settings.fields.storeResponsePayloads')}
              hint={t('settings.fields.storeResponsePayloadsHint')}
              checked={form.storeResponsePayloads}
              onCheckedChange={(checked) => onSetForm((previous) => ({ ...previous, storeResponsePayloads: checked }))}
            />
            <ToggleCard
              label={t('settings.fields.enableRoutingFallback')}
              hint={t('settings.fields.enableRoutingFallbackHint')}
              checked={form.enableRoutingFallback}
              onCheckedChange={(checked) => onSetForm((previous) => ({ ...previous, enableRoutingFallback: checked }))}

            />
          </div>

          <div className="rounded-xl bg-secondary px-4 py-5 md:col-span-2">
            <Label className="text-xs uppercase tracking-wide text-muted-foreground">{t('settings.fields.defaults')}</Label>
            <p className="mt-2 text-sm">{defaultsSummary ?? t('settings.defaults.none')}</p>
          </div>
        </div>
      </CardContent>
    </Card>
  )
}

export function ProtocolSection({
  errors,
  form,
  onSetForm,
  protocolChangesPending,
  sectionRef
}: {
  errors: FormErrors
  form: FormState
  onSetForm: Dispatch<SetStateAction<FormState>>
  protocolChangesPending: boolean
  sectionRef?: Ref<HTMLDivElement>
}) {
  const { t } = useTranslation()

  return (
    <Card
      id="section-protocol"
      ref={sectionRef}
      className="bg-card shadow-[var(--surface-shadow)]"
    >
      <CardContent className="space-y-6 pt-6">
        <div>
          <h3 className="text-sm font-semibold">{t('settings.sections.protocol')}</h3>
          <p className="mt-1 text-xs text-muted-foreground">{t('settings.protocol.description')}</p>
        </div>

        {protocolChangesPending ? (
          <div className="rounded-xl bg-warning-bg ring-1 ring-warning/30 p-4">
            <div className="flex items-start gap-3">
              <AlertCircle className="mt-0.5 h-5 w-5 flex-shrink-0 text-warning" />
              <div className="space-y-2">
                <p className="text-sm font-medium text-foreground">{t('settings.protocol.restartWarning')}</p>
                <p className="text-xs text-muted-foreground">{t('settings.protocol.restartHint')}</p>
                <code className="block rounded-lg border border-border bg-secondary px-3 py-2 text-xs font-mono text-foreground">cc-gw restart --daemon</code>
                <p className="text-xs text-muted-foreground">{t('settings.protocol.restartTip')}</p>
              </div>
            </div>
          </div>
        ) : null}

        {errors.protocol ? (
          <div className="rounded-xl bg-destructive/10 ring-1 ring-destructive/30 p-4 text-sm text-destructive">
            <AlertCircle className="mr-2 inline h-4 w-4" />
            {errors.protocol}
          </div>
        ) : null}

        <div className="rounded-xl bg-secondary p-5">
          <div className="mb-4 flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
            <div className="space-y-1">
              <Label className="text-sm font-medium text-foreground">{t('settings.protocol.http.enable')}</Label>
              <p className="text-xs text-muted-foreground">{t('settings.protocol.http.hint')}</p>
            </div>
            <Switch
              aria-label={t('settings.protocol.http.enable')}
              checked={form.httpEnabled}
              onCheckedChange={(checked) => onSetForm((previous) => ({ ...previous, httpEnabled: checked }))}
            />
          </div>

          {form.httpEnabled ? (
            <div className="mt-4 border-t border-border pt-4">
              <p className="text-xs text-muted-foreground">
                {t('settings.protocol.http.listener', {
                  address: `${form.httpHost || '127.0.0.1'}:${form.httpPort || '4100'}`
                })}
              </p>
            </div>
          ) : null}
        </div>

        <div className="rounded-xl bg-secondary p-5">
          <div className="mb-4 flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
            <div className="space-y-1">
              <div className="flex items-center gap-2">
                <Label className="text-sm font-medium text-foreground">{t('settings.protocol.https.enable')}</Label>
                <Shield className="h-4 w-4 text-muted-foreground" />
              </div>
              <p className="text-xs text-muted-foreground">{t('settings.protocol.https.hint')}</p>
            </div>
            <Switch
              aria-label={t('settings.protocol.https.enable')}
              checked={form.httpsEnabled}
              onCheckedChange={(checked) => onSetForm((previous) => ({ ...previous, httpsEnabled: checked }))}
            />
          </div>

          {form.httpsEnabled ? (
            <div className="mt-4 space-y-4 border-t border-border pt-4">
              <div className="grid gap-4 sm:grid-cols-2">
                <div className="space-y-2">
                  <Label>{t('settings.protocol.https.port')}</Label>
                  <Input type="number" min={1} max={65535} value={form.httpsPort} onChange={(e) => onSetForm((previous) => ({ ...previous, httpsPort: e.target.value }))} aria-invalid={Boolean(errors.httpsPort)} />
                  {errors.httpsPort ? <p className="text-xs text-destructive">{errors.httpsPort}</p> : null}
                </div>
                <div className="space-y-2">
                  <Label>{t('settings.protocol.https.host')}</Label>
                  <Input value={form.httpsHost} onChange={(e) => onSetForm((previous) => ({ ...previous, httpsHost: e.target.value }))} placeholder="127.0.0.1" />
                </div>
              </div>

              <ProtocolPathField label={t('settings.protocol.https.keyPath')} value={form.httpsKeyPath} onChange={(value) => onSetForm((previous) => ({ ...previous, httpsKeyPath: value }))} placeholder="~/.cc-gw/certs/key.pem" />
              <ProtocolPathField label={t('settings.protocol.https.certPath')} value={form.httpsCertPath} onChange={(value) => onSetForm((previous) => ({ ...previous, httpsCertPath: value }))} placeholder="~/.cc-gw/certs/cert.pem" />
              <ProtocolPathField label={t('settings.protocol.https.caPath')} value={form.httpsCaPath} onChange={(value) => onSetForm((previous) => ({ ...previous, httpsCaPath: value }))} placeholder="留空则不使用" />

              <div className="rounded-xl bg-warning-bg ring-1 ring-warning/30 p-4">
                <div className="flex items-start gap-3">
                  <AlertCircle className="mt-0.5 h-5 w-5 flex-shrink-0 text-warning" />
                  <div className="flex-1 space-y-1.5">
                    <p className="text-sm font-medium text-warning">{t('settings.protocol.https.warning')}</p>
                    <p className="text-xs leading-relaxed text-warning">{t('settings.protocol.https.tip')}</p>
                  </div>
                </div>
              </div>
            </div>
          ) : null}
        </div>
      </CardContent>
    </Card>
  )
}

export function SecuritySection({
  authErrors,
  authForm,
  authLoading,
  authSettings,
  form,
  needsPassword,
  onSetAuthForm,
  sectionRef
}: {
  authErrors: AuthFormErrors
  authForm: AuthFormState
  authLoading: boolean
  authSettings: { enabled: boolean; username?: string } | null
  form: FormState
  needsPassword: boolean
  onSetAuthForm: Dispatch<SetStateAction<AuthFormState>>
  sectionRef?: Ref<HTMLDivElement>
}) {
  const { t } = useTranslation()

  const exposedHttp = form.httpEnabled && !isLoopbackHost(form.httpHost)
  const exposedHttps = form.httpsEnabled && !isLoopbackHost(form.httpsHost)
  const remoteExposed = exposedHttp || exposedHttps
  const storesPayloads = form.storeRequestPayloads || form.storeResponsePayloads

  const checklist = [
    {
      key: 'binding',
      tone: remoteExposed ? 'attention' : 'ok',
      title: t('settings.securityChecklist.items.binding.title'),
      body: t(
        remoteExposed
          ? 'settings.securityChecklist.items.binding.attention'
          : 'settings.securityChecklist.items.binding.ok'
      )
    },
    {
      key: 'auth',
      tone: authForm.enabled ? 'ok' : remoteExposed ? 'attention' : 'info',
      title: t('settings.securityChecklist.items.auth.title'),
      body: t(
        authForm.enabled
          ? 'settings.securityChecklist.items.auth.ok'
          : 'settings.securityChecklist.items.auth.attention'
      )
    },
    {
      key: 'wildcard',
      tone: remoteExposed ? 'attention' : 'info',
      title: t('settings.securityChecklist.items.wildcard.title'),
      body: t(
        remoteExposed
          ? 'settings.securityChecklist.items.wildcard.remote'
          : 'settings.securityChecklist.items.wildcard.local'
      )
    },
    {
      key: 'https',
      tone: form.httpsEnabled ? 'ok' : remoteExposed ? 'attention' : 'info',
      title: t('settings.securityChecklist.items.https.title'),
      body: t(
        form.httpsEnabled
          ? 'settings.securityChecklist.items.https.ok'
          : 'settings.securityChecklist.items.https.attention'
      )
    },
    {
      key: 'payload',
      tone: storesPayloads ? (remoteExposed ? 'attention' : 'info') : 'ok',
      title: t('settings.securityChecklist.items.payload.title'),
      body: t(
        storesPayloads
          ? 'settings.securityChecklist.items.payload.attention'
          : 'settings.securityChecklist.items.payload.ok'
      )
    }
  ] as const

  return (
    <Card
      id="section-security"
      ref={sectionRef}
      className="bg-card shadow-[var(--surface-shadow)]"
    >
      <CardContent className="space-y-5 pt-6">
        <div>
          <h3 className="text-sm font-semibold">{t('settings.sections.security')}</h3>
          <p className="mt-1 text-xs text-muted-foreground">{t('settings.auth.description')}</p>
        </div>

        {authLoading && !authSettings ? (
          <PageLoadingState compact label={t('common.loading')} />
        ) : (
          <div className="space-y-6">
            <div className="flex flex-col gap-4 rounded-xl bg-secondary p-4 sm:flex-row sm:items-center sm:justify-between">
              <div className="space-y-2">
                <Label className="text-sm font-medium">{t('settings.auth.enable')}</Label>
                <p className="text-xs text-muted-foreground">{t('settings.auth.enableHint')}</p>
                <div className="flex flex-wrap gap-2 text-xs font-medium text-muted-foreground">
                  <span className="rounded-lg bg-secondary px-3 py-1 text-[11px] tracking-[0.08em]">/ui</span>
                  <span className="rounded-lg bg-secondary px-3 py-1 text-[11px] tracking-[0.08em]">/api/*</span>
                  <span className="rounded-lg bg-secondary px-3 py-1 text-[11px] tracking-[0.08em]">Cookie Session</span>
                </div>
              </div>
              <div className="flex items-center gap-3 self-start sm:self-auto">
                <Badge variant={authForm.enabled ? 'success' : 'secondary'}>
                  {authForm.enabled ? t('settings.auth.statusEnabled') : t('settings.auth.statusDisabled')}
                </Badge>
                <Switch
                  aria-label={t('settings.auth.enable')}
                  checked={authForm.enabled}
                  onCheckedChange={(checked) => onSetAuthForm((previous) => ({ ...previous, enabled: checked }))}
                />
              </div>
            </div>

            <div className="grid gap-6 lg:grid-cols-[minmax(0,1fr)_minmax(0,0.85fr)]">
              <div className="grid gap-4 sm:grid-cols-2">
                <div className="space-y-2 sm:col-span-2">
                  <Label>{t('settings.auth.username')}</Label>
                  <Input value={authForm.username} onChange={(e) => onSetAuthForm((previous) => ({ ...previous, username: e.target.value }))} placeholder={t('settings.auth.usernamePlaceholder')} />
                  {authErrors.username ? <p className="text-xs text-destructive">{authErrors.username}</p> : null}
                </div>
                <div className="space-y-2">
                  <Label>{t('settings.auth.password')}</Label>
                  <Input type="password" value={authForm.password} disabled={!authForm.enabled} onChange={(e) => onSetAuthForm((previous) => ({ ...previous, password: e.target.value }))} placeholder={t('settings.auth.passwordPlaceholder')} />
                  {authErrors.password ? (
                    <p className="text-xs text-destructive">{authErrors.password}</p>
                  ) : (
                    <p className="text-xs text-muted-foreground">{t(needsPassword ? 'settings.auth.passwordHintRequired' : 'settings.auth.passwordHintOptional')}</p>
                  )}
                </div>
                <div className="space-y-2">
                  <Label>{t('settings.auth.confirmPassword')}</Label>
                  <Input type="password" value={authForm.confirmPassword} disabled={!authForm.enabled} onChange={(e) => onSetAuthForm((previous) => ({ ...previous, confirmPassword: e.target.value }))} placeholder={t('settings.auth.confirmPasswordPlaceholder')} />
                  {authErrors.confirmPassword ? <p className="text-xs text-destructive">{authErrors.confirmPassword}</p> : null}
                </div>
              </div>

              <div className="flex flex-col gap-4">
                <div className="rounded-xl bg-secondary p-4">
                  <p className="text-[10px] font-semibold uppercase tracking-[0.34em] text-muted-foreground">{t('settings.auth.status')}</p>
                  <p className="mt-2 text-base font-semibold">{authSettings?.enabled ? t('settings.auth.statusEnabled') : t('settings.auth.statusDisabled')}</p>
                  {authSettings?.username ? (
                    <div className="mt-3 rounded-lg bg-background px-3 py-2 text-xs font-medium text-foreground">{t('settings.auth.username')}: {authSettings.username}</div>
                  ) : null}
                </div>
                <div className="rounded-xl bg-secondary px-4 py-3 text-xs text-muted-foreground">
                  {t(needsPassword ? 'settings.auth.passwordHintRequired' : 'settings.auth.passwordHintOptional')}
                </div>
              </div>
            </div>
          </div>
        )}

        <div className="space-y-3 rounded-xl border border-border p-4">
          <div className="flex items-start gap-3">
            <Shield className="mt-0.5 h-4 w-4 flex-shrink-0 text-muted-foreground" />
            <div>
              <h4 className="text-sm font-semibold">{t('settings.securityChecklist.title')}</h4>
              <p className="mt-1 text-xs leading-relaxed text-muted-foreground">
                {t('settings.securityChecklist.description')}
              </p>
            </div>
          </div>
          <ul className="space-y-2">
            {checklist.map((item) => (
              <li
                key={item.key}
                className="flex flex-col gap-2 rounded-lg bg-secondary px-3 py-2.5 sm:flex-row sm:items-start sm:justify-between"
              >
                <div className="min-w-0">
                  <p className="text-sm font-medium">{item.title}</p>
                  <p className="mt-0.5 text-xs leading-relaxed text-muted-foreground">{item.body}</p>
                </div>
                <Badge
                  className="self-start"
                  variant={item.tone === 'ok' ? 'success' : item.tone === 'attention' ? 'warning' : 'secondary'}
                >
                  {t(
                    item.tone === 'ok'
                      ? 'settings.securityChecklist.status.ok'
                      : item.tone === 'attention'
                        ? 'settings.securityChecklist.status.attention'
                        : 'settings.securityChecklist.status.info'
                  )}
                </Badge>
              </li>
            ))}
          </ul>
        </div>
      </CardContent>
    </Card>
  )
}

/** Billing section (v0.16): display currency, single USD↔CNY rate input,
 *  per-model price overrides, and a read-only builtin price table. All costs
 *  are query-time estimates — saving re-prices history retroactively. */
export function BillingSection({
  errors,
  form,
  onSetForm,
  sectionRef
}: {
  errors: BillingFormErrors
  form: BillingFormState
  onSetForm: Dispatch<SetStateAction<BillingFormState>>
  sectionRef?: Ref<HTMLDivElement>
}) {
  const { t } = useTranslation()
  const [builtinFilter, setBuiltinFilter] = useState('')

  const pricesQuery = useApiQuery<BillingPricesResponse, ApiError>(
    queryKeys.billing.prices(),
    billingApi.pricesRequest()
  )

  const updateRow = (index: number, patch: Partial<BillingFormState['overrides'][number]>) => {
    onSetForm((previous) => ({
      ...previous,
      overrides: previous.overrides.map((row, i) => (i === index ? { ...row, ...patch } : row))
    }))
  }
  const removeRow = (index: number) => {
    onSetForm((previous) => ({ ...previous, overrides: previous.overrides.filter((_, i) => i !== index) }))
  }
  const addRow = () => {
    onSetForm((previous) => ({
      ...previous,
      overrides: [
        ...previous.overrides,
        { key: '', currency: 'CNY', input: '', output: '', cacheRead: '', cacheCreation: '', label: '' }
      ]
    }))
  }

  const builtinEntries = useMemo(() => {
    const entries = pricesQuery.data?.entries ?? []
    const needle = builtinFilter.trim().toLowerCase()
    return needle ? entries.filter((entry) => entry.key.toLowerCase().includes(needle)) : entries
  }, [pricesQuery.data, builtinFilter])

  const priceCell = (value: number) => value.toLocaleString(undefined, { maximumFractionDigits: 4 })

  return (
    <Card
      id="section-billing"
      ref={sectionRef}
      className="bg-card shadow-[var(--surface-shadow)]"
    >
      <CardContent className="space-y-6 pt-6">
        <div>
          <h3 className="text-sm font-semibold">{t('settings.sections.billing')}</h3>
          <p className="mt-1 text-xs text-muted-foreground">{t('billing.description')}</p>
        </div>

        <div className="grid gap-4 sm:grid-cols-2">
          <div className="space-y-2">
            <Label>{t('billing.displayCurrency')}</Label>
            <Select
              value={form.displayCurrency}
              onValueChange={(value) =>
                onSetForm((previous) => ({
                  ...previous,
                  displayCurrency: value === 'USD' ? 'USD' : 'CNY'
                }))
              }
            >
              <SelectTrigger aria-label={t('billing.displayCurrency')}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="CNY">CNY（¥）</SelectItem>
                <SelectItem value="USD">USD（$）</SelectItem>
              </SelectContent>
            </Select>
            <p className="text-xs text-muted-foreground">{t('billing.displayCurrencyHint')}</p>
          </div>
          <div className="space-y-2">
            <Label>{t('billing.rateLabel')}</Label>
            <Input
              type="number"
              min="0"
              step="0.0001"
              value={form.usdCnyRate}
              onChange={(event) =>
                onSetForm((previous) => ({ ...previous, usdCnyRate: event.target.value }))
              }
              aria-invalid={Boolean(errors.usdCnyRate)}
            />
            {errors.usdCnyRate ? (
              <p className="text-xs text-destructive">{errors.usdCnyRate}</p>
            ) : (
              <p className="text-xs text-muted-foreground">
                {t('billing.rateHint', {
                  value: (1 / (Number(form.usdCnyRate) || 1)).toFixed(4)
                })}
              </p>
            )}
          </div>
        </div>

        <div className="space-y-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <p className="text-sm font-medium">{t('billing.overrides.title')}</p>
              <p className="mt-0.5 text-xs text-muted-foreground">{t('billing.overrides.description')}</p>
            </div>
            <Button type="button" variant="outline" size="sm" onClick={addRow}>
              <Plus className="mr-1.5 h-3.5 w-3.5" aria-hidden="true" />
              {t('billing.overrides.add')}
            </Button>
          </div>

          <div className="space-y-3">
            {form.overrides.map((row, index) => {
              const rowErrors = errors.overrides?.[index]
              return (
                <div
                  key={index}
                  data-testid={`billing-override-row-${index}`}
                  className="grid gap-3 rounded-xl bg-secondary/60 p-3 lg:grid-cols-[minmax(0,1.4fr)_auto_repeat(4,minmax(0,0.8fr))_auto] lg:items-end"
                >
                  <div className="space-y-1">
                    <Label className="text-xs text-muted-foreground">{t('billing.overrides.key')}</Label>
                    <Input
                      value={row.key}
                      onChange={(event) => updateRow(index, { key: event.target.value })}
                      placeholder="claude-sonnet-4-5 / acme:internal-model"
                      aria-invalid={Boolean(rowErrors?.key)}
                    />
                    {rowErrors?.key ? (
                      <p className="text-xs text-destructive">{rowErrors.key}</p>
                    ) : (
                      <p className="text-xs text-muted-foreground/70">{t('billing.overrides.keyHint')}</p>
                    )}
                  </div>
                  <div className="space-y-1">
                    <Label className="text-xs text-muted-foreground">{t('billing.overrides.currency')}</Label>
                    <Select
                      value={row.currency}
                      onValueChange={(value) => updateRow(index, { currency: value })}
                    >
                      <SelectTrigger className="w-[92px]" aria-label={t('billing.overrides.currency')}>
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="CNY">CNY</SelectItem>
                        <SelectItem value="USD">USD</SelectItem>
                      </SelectContent>
                    </Select>
                  </div>
                  {(
                    [
                      ['input', 'priceInput'],
                      ['output', 'priceOutput'],
                      ['cacheRead', 'priceCacheRead'],
                      ['cacheCreation', 'priceCacheCreation']
                    ] as const
                  ).map(([field, labelKey]) => (
                    <div key={field} className="space-y-1">
                      <Label className="text-xs text-muted-foreground">{t(`billing.overrides.${labelKey}`)}</Label>
                      <Input
                        type="number"
                        min="0"
                        step="0.0001"
                        value={row[field]}
                        onChange={(event) => updateRow(index, { [field]: event.target.value })}
                      />
                    </div>
                  ))}
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    className="text-destructive hover:text-destructive"
                    onClick={() => removeRow(index)}
                    disabled={form.overrides.length === 1}
                    aria-label={t('billing.overrides.remove')}
                  >
                    <Trash2 className="h-4 w-4" aria-hidden="true" />
                  </Button>
                  {rowErrors?.prices ? (
                    <p className="text-xs text-destructive lg:col-span-7">{rowErrors.prices}</p>
                  ) : null}
                </div>
              )
            })}
          </div>
        </div>

        <Disclosure
          summary={<span className="text-sm font-medium">{t('billing.builtin.title')}</span>}
          badge={
            <Badge variant="secondary" className="text-[10px]">{builtinEntries.length}</Badge>
          }
          contentClassName="border-t border-border p-4"
        >
          <div className="space-y-3">
            <p className="text-xs text-muted-foreground">{t('billing.builtin.description')}</p>
            <Input
              value={builtinFilter}
              onChange={(event) => setBuiltinFilter(event.target.value)}
              placeholder={t('billing.builtin.filterPlaceholder')}
              className="max-w-xs"
            />
            {pricesQuery.isPending ? (
              <PageLoadingState compact label={t('common.loadingShort')} />
            ) : pricesQuery.isError ? (
              <p className="text-xs text-destructive">
                {t('billing.builtin.loadError', { message: pricesQuery.error?.message ?? '' })}
              </p>
            ) : (
              <div className="max-h-[320px] overflow-auto rounded-lg border border-border bg-card">
                <table className="w-full text-xs">
                  <thead className="sticky top-0 bg-secondary text-left uppercase tracking-wider text-muted-foreground">
                    <tr>
                      <th className="px-3 py-2 font-semibold">{t('billing.builtin.columns.key')}</th>
                      <th className="px-3 py-2 font-semibold">{t('billing.builtin.columns.source')}</th>
                      <th className="px-3 py-2 text-right font-semibold">{t('billing.builtin.columns.input')}</th>
                      <th className="px-3 py-2 text-right font-semibold">{t('billing.builtin.columns.output')}</th>
                      <th className="px-3 py-2 text-right font-semibold">{t('billing.builtin.columns.cacheRead')}</th>
                      <th className="px-3 py-2 text-right font-semibold">{t('billing.builtin.columns.cacheCreation')}</th>
                      <th className="px-3 py-2 text-right font-semibold">{t('billing.builtin.columns.cacheWrite30m')}</th>
                      <th className="px-3 py-2 text-right font-semibold">{t('billing.builtin.columns.cacheWrite12h')}</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-border/60">
                    {builtinEntries.map((entry) => (
                      <tr key={`${entry.source}:${entry.key}`} className="tabular-nums">
                        <td className="px-3 py-1.5 font-mono">{entry.key}</td>
                        <td className="px-3 py-1.5">
                          <Badge variant={entry.source === 'override' ? 'default' : 'secondary'} className="text-[10px]">
                            {entry.source}
                          </Badge>
                        </td>
                        <td className="px-3 py-1.5 text-right">{priceCell(entry.input)}</td>
                        <td className="px-3 py-1.5 text-right">{priceCell(entry.output)}</td>
                        <td className="px-3 py-1.5 text-right">{priceCell(entry.cacheRead)}</td>
                        <td className="px-3 py-1.5 text-right">{priceCell(entry.cacheCreation)}</td>
                        <td className="px-3 py-1.5 text-right">{priceCell(entry.cacheWrite30m)}</td>
                        <td className="px-3 py-1.5 text-right">{priceCell(entry.cacheWrite12h)}</td>
                      </tr>
                    ))}
                    {builtinEntries.length === 0 ? (
                      <tr>
                        <td colSpan={8} className="px-3 py-4 text-center text-muted-foreground">
                          {t('billing.builtin.empty')}
                        </td>
                      </tr>
                    ) : null}
                  </tbody>
                </table>
              </div>
            )}
            <p className="text-xs text-muted-foreground/70">{t('billing.builtin.footnote')}</p>
          </div>
        </Disclosure>

        <div className="rounded-xl bg-secondary px-4 py-3 text-xs text-muted-foreground">
          {t('billing.estimateNote')}
        </div>
      </CardContent>
    </Card>
  )
}

export function ConfigFileSection({
  configPath,
  onCopyPath,
  sectionRef
}: {
  configPath: string
  onCopyPath: () => void
  sectionRef?: Ref<HTMLDivElement>
}) {
  const { t } = useTranslation()

  return (
    <Card
      id="section-config-file"
      ref={sectionRef}
      className="bg-card shadow-[var(--surface-shadow)]"
    >
      <CardContent className="space-y-3 pt-6">
        <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
          <div>
            <h3 className="text-sm font-semibold">{t('settings.sections.configFile')}</h3>
            <p className="mt-1 text-xs text-muted-foreground">{t('settings.file.description')}</p>
          </div>
          <Button variant="outline" size="sm" onClick={onCopyPath} className="w-full sm:w-auto">
            <Copy className="mr-2 h-4 w-4" />
            {t('common.actions.copy')}
          </Button>
        </div>
        {/* The data dir is a per-run temp dir under the e2e harness, so the
            path is volatile — masked for visual tests. */}
        <code data-visual-volatile="true" className="block break-all rounded-lg bg-secondary px-4 py-3 text-xs font-mono text-muted-foreground">
          {configPath || t('settings.file.unknown')}
        </code>
        <div className="rounded-lg bg-secondary px-4 py-3 text-xs text-muted-foreground">
          {t('help.note')}
        </div>
      </CardContent>
    </Card>
  )
}

export function CleanupSection({
  cleaning,
  clearingAll,
  compacting,
  dbSizeDisplay,
  onCompact,
  onOpenCleanup,
  onOpenClearAll,
  sectionRef
}: {
  cleaning: boolean
  clearingAll: boolean
  compacting: boolean
  dbSizeDisplay: string
  onCompact: () => void
  onOpenCleanup: () => void
  onOpenClearAll: () => void
  sectionRef?: Ref<HTMLDivElement>
}) {
  const { t } = useTranslation()

  return (
    <Card
      id="section-cleanup"
      ref={sectionRef}
      className="bg-card shadow-[var(--surface-shadow)]"
    >
      <CardContent className="space-y-4 pt-6">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div>
            <h3 className="text-sm font-semibold">{t('settings.sections.cleanup')}</h3>
            <p className="mt-1 text-xs text-muted-foreground">{t('settings.cleanup.description')}</p>
          </div>
          <div className="rounded-lg bg-secondary px-3 py-1.5 text-xs">
            <span className="text-muted-foreground">{t('settings.cleanup.dbSizeLabel')}: </span>
            <span className="font-semibold tabular-nums text-foreground">{dbSizeDisplay}</span>
          </div>
        </div>
        <div className="rounded-lg bg-secondary px-4 py-3 text-xs text-muted-foreground">
          {t('settings.cleanup.confirmCleanup')}
        </div>
        <div className="grid gap-4 lg:grid-cols-2">
          <div className="rounded-xl border border-warning/30 bg-warning-bg p-5">
            <div className="space-y-2">
              <Badge variant="warning">{t('settings.cleanup.softLabel')}</Badge>
              <p className="text-sm font-medium">{t('settings.cleanup.softTitle')}</p>
              <p className="text-xs text-muted-foreground">{t('settings.cleanup.softDescription')}</p>
              <Button variant="outline" onClick={onOpenCleanup} disabled={cleaning} className="w-full sm:w-auto">
                {cleaning ? t('common.actions.cleaning') : t('common.actions.cleanup')}
              </Button>
            </div>
          </div>
          <div className="rounded-xl border border-destructive/30 bg-destructive/10 p-5 text-destructive">
            <div className="space-y-2">
              <Badge variant="outline" className="border-destructive/40 bg-destructive/10 text-destructive">{t('settings.cleanup.hardLabel')}</Badge>
              <p className="text-sm font-medium">{t('settings.cleanup.hardTitle')}</p>
              <p className="text-xs text-muted-foreground">{t('settings.cleanup.clearAllWarning')}</p>
              <Button variant="destructive" onClick={onOpenClearAll} disabled={clearingAll} className="w-full sm:w-auto">
                {clearingAll ? t('settings.cleanup.clearingAll') : t('settings.cleanup.clearAll')}
              </Button>
            </div>
          </div>
        </div>
        {/* Non-destructive: VACUUM reclaims file space left by deleted rows. */}
        <div className="rounded-xl border border-border bg-secondary/40 p-5">
          <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
            <div className="space-y-1">
              <p className="text-sm font-medium">{t('settings.cleanup.compactTitle')}</p>
              <p className="text-xs text-muted-foreground">{t('settings.cleanup.compactDescription')}</p>
            </div>
            <Button variant="outline" onClick={onCompact} disabled={compacting} className="w-full sm:w-auto">
              {compacting ? t('common.actions.compacting') : t('common.actions.compact')}
            </Button>
          </div>
        </div>
      </CardContent>
    </Card>
  )
}

export function StickySettingsSaveBar({
  dirtyCount,
  hasSaveFailure,
  protocolChangesPending,
  onReset,
  onSave,
  saving
}: {
  dirtyCount: number
  hasSaveFailure: boolean
  protocolChangesPending: boolean
  onReset: () => void
  onSave: () => void
  saving: boolean
}) {
  const { t } = useTranslation()

  if (dirtyCount === 0) {
    return null
  }

  return (
    <div
      data-testid="settings-save-bar"
      className="sticky bottom-4 z-20 flex flex-col gap-3 rounded-xl bg-card border border-border px-6 py-5 shadow-[var(--surface-shadow-lg)] md:flex-row md:items-center md:justify-between"
    >
      <div className="space-y-1">
        <Badge variant="secondary">{t('settings.overview.unsavedCount', { count: dirtyCount })}</Badge>
        <p className={cn('text-sm', hasSaveFailure ? 'text-destructive' : 'text-muted-foreground')}>
          {hasSaveFailure
            ? t('settings.saveBar.partialFailure')
            : protocolChangesPending
              ? t('settings.toast.protocolRestartRequired')
              : t('modelManagement.actions.footerDirtyHint')}
        </p>
      </div>
      <div className="grid gap-2 sm:grid-cols-2 lg:flex lg:flex-wrap lg:items-center">
        <Button variant="outline" onClick={onReset} disabled={saving} className="w-full lg:w-auto">
          {t('common.actions.reset')}
        </Button>
        <Button onClick={onSave} disabled={saving} className="w-full lg:w-auto">
          {saving ? t('common.actions.saving') : t('common.actions.save')}
        </Button>
      </div>
    </div>
  )
}

function ToggleCard({
  checked,
  className,
  hint,
  hintClassName,
  label,
  labelClassName,
  onCheckedChange
}: {
  checked: boolean
  className?: string
  hint: string
  hintClassName?: string
  label: string
  labelClassName?: string
  onCheckedChange: (checked: boolean) => void
}) {
  return (
    <div
      className={cn(
        'flex flex-col gap-3 rounded-xl bg-secondary p-4 sm:flex-row sm:items-center sm:justify-between',
        className
      )}
    >
      <div className="space-y-1">
        <Label className={cn('text-sm font-semibold text-foreground', labelClassName)}>{label}</Label>
        <p className={cn('text-xs text-muted-foreground', hintClassName)}>{hint}</p>
      </div>
      <Switch
        aria-label={label}
        checked={checked}
        onCheckedChange={onCheckedChange}
        className="self-start sm:self-auto"
      />
    </div>
  )
}

function ProtocolPathField({
  label,
  onChange,
  placeholder,
  value
}: {
  label: string
  onChange: (value: string) => void
  placeholder: string
  value: string
}) {
  return (
    <div className="space-y-2">
      <Label>{label}</Label>
      <Input value={value} onChange={(event) => onChange(event.target.value)} placeholder={placeholder} className="font-mono text-xs" />
    </div>
  )
}
