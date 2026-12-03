import type { AxiosRequestConfig } from 'axios'
import axios from 'axios'
import i18n from '@/i18n'
import { apiClient, requestJson, unwrapResponse } from '@/services/api'
import type { ConfigInfoResponse, GatewayConfig } from '@/types/providers'

export interface ProviderSummary {
  id: string
  label?: string
}

export interface ConfigSaveResponse {
  success: boolean
  revision: number
}

export const gatewayApi = {
  configRequest(): AxiosRequestConfig {
    return { url: '/api/config', method: 'GET' }
  },

  configInfoRequest(): AxiosRequestConfig {
    return { url: '/api/config/info', method: 'GET' }
  },

  providersRequest(): AxiosRequestConfig {
    return { url: '/api/providers', method: 'GET' }
  },

  configInfo: async (): Promise<ConfigInfoResponse> => {
    return requestJson<ConfigInfoResponse>(gatewayApi.configInfoRequest())
  },

  providers: async (): Promise<ProviderSummary[]> => {
    return requestJson<ProviderSummary[]>(gatewayApi.providersRequest())
  },

  saveConfig: async (config: GatewayConfig): Promise<number> => {
    const { revision, ...payload } = config
    const headers =
      revision === undefined ? undefined : { 'If-Match': `"${revision}"` }
    try {
      const data = await unwrapResponse(
        apiClient.put<ConfigSaveResponse>('/api/config', payload, { headers })
      )
      return data.revision
    } catch (error) {
      // A 409 means another window/tab saved first; surface a localized
      // message instead of the raw server text so both locales stay in sync.
      if (axios.isAxiosError(error) && error.response?.status === 409) {
        throw new Error(i18n.t('common.configConflict'))
      }
      throw error
    }
  }
}
