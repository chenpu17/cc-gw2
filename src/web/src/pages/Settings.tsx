import { useEffect } from 'react'
import { useTranslation } from 'react-i18next'
import { useBlocker } from 'react-router-dom'
import { ConfirmDialog } from '@/components/ConfirmDialog'
import { PageLoadingState } from '@/components/PageState'
import { PageToolbar } from '@/components/PageToolbar'
import { Card, CardContent } from '@/components/ui/card'
import {
  BasicsSection,
  BillingSection,
  CleanupSection,
  ConfigFileSection,
  ProtocolSection,
  SecuritySection,
  SettingsSectionNav,
  StickySettingsSaveBar
} from './settings/SettingsSections'
import { useSettingsPageState } from './settings/useSettingsPageState'

export default function SettingsPage() {
  const { t } = useTranslation()
  const state = useSettingsPageState()
  const dirtyCount = Number(state.isConfigDirty) + Number(state.isAuthDirty) + Number(state.isBillingDirty)

  // Settings drafts are otherwise dropped silently on navigation; match the
  // providers/routing pages' guard.
  const hasUnsavedChanges = dirtyCount > 0
  const routeBlocker = useBlocker(
    ({ currentLocation, nextLocation }) =>
      hasUnsavedChanges && currentLocation.pathname !== nextLocation.pathname
  )
  useEffect(() => {
    if (!hasUnsavedChanges) return
    const handler = (event: BeforeUnloadEvent) => {
      event.preventDefault()
      event.returnValue = ''
    }
    window.addEventListener('beforeunload', handler)
    return () => window.removeEventListener('beforeunload', handler)
  }, [hasUnsavedChanges])

  return (
    <div className="flex flex-col gap-6">
      <PageToolbar
        info={dirtyCount > 0 ? (
          <span className="rounded-lg bg-warning-bg px-2.5 py-1 text-xs font-medium text-warning">
            {t('settings.overview.unsavedCount', { count: dirtyCount })}
          </span>
        ) : null}
        status={state.protocolChangesPending ? (
          <span className="text-xs text-muted-foreground">
            {t('settings.protocol.restartWarning')}
          </span>
        ) : null}
        actions={null}
      />

      {state.isLoading ? (
        <PageLoadingState label={t('common.loading')} />
      ) : !state.config ? (
        <Card>
          <CardContent className="pt-6">
            <p className="text-sm font-medium text-destructive">{t('settings.toast.missingConfig')}</p>
          </CardContent>
        </Card>
      ) : (
        <>
          <div className="grid gap-6 xl:grid-cols-[200px_minmax(0,1fr)]">
            <SettingsSectionNav
              activeSection={state.activeSection}
              dirtySections={state.sectionDirty}
              saveFailures={state.saveFailures}
              onSelectSection={state.handleSectionClick}
            />

            <div className="flex min-w-0 flex-col gap-6">
              <BasicsSection
                defaultsSummary={state.defaultsSummary}
                errors={state.errors}
                form={state.form}
                onInputChange={state.handleInputChange}
                onSetForm={state.setForm}
                sectionRef={state.setSectionRef('section-basics')}
              />

              <ProtocolSection
                errors={state.errors}
                form={state.form}
                onSetForm={state.setForm}
                protocolChangesPending={state.protocolChangesPending}
                sectionRef={state.setSectionRef('section-protocol')}
              />

              <SecuritySection
                authErrors={state.authErrors}
                authForm={state.authForm}
                authLoading={state.authQuery.isPending || (!state.authSettings && state.authQuery.isFetching)}
                authSettings={state.authSettings}
                form={state.form}
                needsPassword={state.needsPassword}
                onSetAuthForm={state.setAuthForm}
                sectionRef={state.setSectionRef('section-security')}
              />

              <BillingSection
                errors={state.billingErrors}
                form={state.billingForm}
                onSetForm={state.setBillingForm}
                sectionRef={state.setSectionRef('section-billing')}
              />

              <ConfigFileSection
                configPath={state.configPath}
                onCopyPath={() => void state.handleCopyPath()}
                sectionRef={state.setSectionRef('section-config-file')}
              />

              <CleanupSection
                cleaning={state.cleaning}
                clearingAll={state.clearingAll}
                compacting={state.compacting}
                dbSizeDisplay={state.dbSizeDisplay}
                onCompact={state.handleCompact}
                onOpenCleanup={() => state.setConfirmCleanupOpen(true)}
                onOpenClearAll={() => state.setConfirmClearAllOpen(true)}
                sectionRef={state.setSectionRef('section-cleanup')}
              />
            </div>
          </div>

          <StickySettingsSaveBar
            dirtyCount={dirtyCount}
            hasSaveFailure={state.saveFailures.config || state.saveFailures.auth}
            protocolChangesPending={state.protocolChangesPending}
            onReset={state.handleResetAll}
            onSave={() => void state.handleSaveAll()}
            saving={state.saving || state.savingAuth}
          />
        </>
      )}

      <ConfirmDialog
        open={state.confirmCleanupOpen}
        onOpenChange={(open) => {
          if (!open && !state.cleaning) {
            state.setConfirmCleanupOpen(false)
          }
        }}
        title={t('settings.cleanup.confirmTitle')}
        description={t('settings.cleanup.confirmDescription')}
        confirmLabel={state.cleaning ? t('common.actions.cleaning') : t('common.actions.cleanup')}
        cancelLabel={t('common.actions.cancel')}
        loading={state.cleaning}
        onConfirm={async () => {
          await state.handleCleanupLogs()
          state.setConfirmCleanupOpen(false)
        }}
      />

      <ConfirmDialog
        open={state.confirmClearAllOpen}
        onOpenChange={(open) => {
          if (!open && !state.clearingAll) {
            state.setConfirmClearAllOpen(false)
          }
        }}
        title={t('settings.cleanup.clearAllTitle')}
        description={t('settings.cleanup.clearAllWarning')}
        confirmLabel={state.clearingAll ? t('settings.cleanup.clearingAll') : t('settings.cleanup.clearAll')}
        cancelLabel={t('common.actions.cancel')}
        loading={state.clearingAll}
        onConfirm={async () => {
          await state.handleClearAllLogs()
          state.setConfirmClearAllOpen(false)
        }}
      />
      <ConfirmDialog
        open={routeBlocker.state === 'blocked'}
        onOpenChange={(open) => {
          if (!open && routeBlocker.state === 'blocked') routeBlocker.reset()
        }}
        title={t('settings.unsaved.title')}
        description={t('settings.unsaved.body')}
        confirmLabel={t('settings.unsaved.confirm')}
        cancelLabel={t('common.actions.cancel')}
        onConfirm={() => {
          if (routeBlocker.state === 'blocked') routeBlocker.proceed()
        }}
      />
    </div>
  )
}
