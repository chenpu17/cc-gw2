import type { AxiosRequestConfig } from 'axios'

export type SessionsQueryParams = Record<string, unknown>

export const sessionsApi = {
  listRequest(params: SessionsQueryParams): AxiosRequestConfig {
    return {
      url: '/api/sessions',
      method: 'GET',
      params
    }
  }
}
