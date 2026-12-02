import { PageToolbar } from '@/components/PageToolbar'
import { LogsFiltersCard } from '@/pages/logs/LogsFiltersCard'
import { LogDetailsDrawer } from '@/pages/logs/LogDetailsDrawer'
import { LogsPageActions } from '@/pages/logs/LogsPageActions'
import { LogsTableCard } from '@/pages/logs/LogsTableCard'
import { useLogsPageState } from '@/pages/logs/useLogsPageState'

export default function LogsPage() {
  const state = useLogsPageState()

  return (
    <div className="flex flex-col gap-4">
      <PageToolbar
        actions={
          <LogsPageActions
            autoRefresh={state.autoRefresh}
            columnOptions={state.columnOptions}
            exporting={state.exporting}
            onExport={() => void state.handleExport()}
            onRefresh={() => void state.logsQuery.refetch()}
            onResetColumns={state.resetVisibleColumns}
            onSetDensity={state.setRowDensity}
            onToggleAutoRefresh={state.setAutoRefresh}
            onToggleColumn={state.toggleColumn}
            refreshing={state.logsQuery.isFetching}
            rowDensity={state.rowDensity}
            visibleColumns={state.visibleColumns}
            visibleColumnSet={state.visibleColumnSet}
            autoHiddenColumns={state.autoHiddenColumns}
          />
        }
      />

      <LogsFiltersCard
        activeFilters={state.activeFilters}
        filtersExpanded={state.filtersExpanded}
        setFiltersExpanded={state.setFiltersExpanded}
        handleResetFilters={state.handleResetFilters}
        activeQuickView={state.activeQuickView}
        applyQuickView={state.applyQuickView}
        providerFilter={state.providerFilter}
        setProviderFilter={state.setProviderFilter}
        endpointFilter={state.endpointFilter}
        setEndpointFilter={state.setEndpointFilter}
        selectedApiKeys={state.selectedApiKeys}
        setSelectedApiKeys={state.setSelectedApiKeys}
        modelFilter={state.modelFilter}
        setModelFilter={state.setModelFilter}
        searchFilter={state.searchFilter}
        setSearchFilter={state.setSearchFilter}
        timePreset={state.timePreset}
        applyTimePreset={state.applyTimePreset}
        clientKindFilter={state.clientKindFilter}
        setClientKindFilter={state.setClientKindFilter}
        sessionFilter={state.sessionFilter}
        setSessionFilter={state.setSessionFilter}
        statusFilter={state.statusFilter}
        setStatusFilter={state.setStatusFilter}
        fromDate={state.fromDate}
        setFromDate={state.setFromDate}
        toDate={state.toDate}
        setToDate={state.setToDate}
        providerOptions={state.providerOptions}
        apiKeys={state.apiKeys}
        apiKeysLoading={state.apiKeysQuery.isLoading}
        customEndpoints={state.customEndpoints}
      />

      <LogsTableCard
        tableScrollRef={state.tableScrollRef}
        visibleColumnSet={state.effectiveVisibleColumnSet}
        visibleColumnCount={state.effectiveVisibleColumnCount}
        autoHiddenColumns={state.autoHiddenColumns}
        logsError={state.logsQuery.isError ? state.logsQuery.error?.message ?? null : null}
        logsPending={state.logsQuery.isPending}
        items={state.items}
        costCurrency={state.costCurrency}
        activeFiltersCount={state.activeFilters.length}
        total={state.total}
        handleResetFilters={state.handleResetFilters}
        handleRetry={() => void state.logsQuery.refetch()}
        providerLabelMap={state.providerLabelMap}
        apiKeyMap={state.apiKeyMap}
        handleOpenDetail={state.handleOpenDetail}
        expandedLogId={state.expandedLogId}
        onToggleExpand={state.handleToggleExpand}
        rowDensity={state.rowDensity}
        showScrollHint={state.showScrollHint}
        pageSize={state.pageSize}
        setPageSize={state.setPageSize}
        page={state.page}
        totalPages={state.totalPages}
        setPage={state.setPage}
      />

      <LogDetailsDrawer
        open={state.isDetailOpen}
        logId={state.selectedLogId}
        onClose={state.handleCloseDetail}
        providerLabelMap={state.providerLabelMap}
        apiKeyMap={state.apiKeyMap}
      />
    </div>
  )
}
