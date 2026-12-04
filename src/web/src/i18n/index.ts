import i18n from 'i18next'
import { initReactI18next } from 'react-i18next'
import { storageKeys } from '@/services/storageKeys'

import zhApp from './locales/zh/app'
import zhNav from './locales/zh/nav'
import zhLanguage from './locales/zh/language'
import zhCommon from './locales/zh/common'
import zhLogin from './locales/zh/login'
import zhDashboard from './locales/zh/dashboard'
import zhLogs from './locales/zh/logs'
import zhModels from './locales/zh/models'
import zhProviders from './locales/zh/providers'
import zhModelManagement from './locales/zh/modelManagement'
import zhEvents from './locales/zh/events'
import zhSettings from './locales/zh/settings'
import zhBilling from './locales/zh/billing'
import zhHelp from './locales/zh/help'
import zhAbout from './locales/zh/about'
import zhApiKeys from './locales/zh/apiKeys'
import zhAccess from './locales/zh/access'
import zhEndpoints from './locales/zh/endpoints'
import zhWorkbench from './locales/zh/workbench'
import zhSetup from './locales/zh/setup'
import zhUsage from './locales/zh/usage'

import enApp from './locales/en/app'
import enNav from './locales/en/nav'
import enLanguage from './locales/en/language'
import enCommon from './locales/en/common'
import enLogin from './locales/en/login'
import enDashboard from './locales/en/dashboard'
import enLogs from './locales/en/logs'
import enModels from './locales/en/models'
import enProviders from './locales/en/providers'
import enModelManagement from './locales/en/modelManagement'
import enEvents from './locales/en/events'
import enSettings from './locales/en/settings'
import enBilling from './locales/en/billing'
import enHelp from './locales/en/help'
import enAbout from './locales/en/about'
import enApiKeys from './locales/en/apiKeys'
import enAccess from './locales/en/access'
import enEndpoints from './locales/en/endpoints'
import enWorkbench from './locales/en/workbench'
import enSetup from './locales/en/setup'
import enUsage from './locales/en/usage'

const resources = {
  zh: {
    translation: {
      app: zhApp,
      nav: zhNav,
      language: zhLanguage,
      common: zhCommon,
      login: zhLogin,
      dashboard: zhDashboard,
      logs: zhLogs,
      models: zhModels,
      providers: zhProviders,
      modelManagement: zhModelManagement,
      events: zhEvents,
      settings: zhSettings,
      billing: zhBilling,
      help: zhHelp,
      about: zhAbout,
      apiKeys: zhApiKeys,
      access: zhAccess,
      endpoints: zhEndpoints,
      workbench: zhWorkbench,
      setup: zhSetup,
      usage: zhUsage
    }
  },
  en: {
    translation: {
      app: enApp,
      nav: enNav,
      language: enLanguage,
      common: enCommon,
      login: enLogin,
      dashboard: enDashboard,
      logs: enLogs,
      models: enModels,
      providers: enProviders,
      modelManagement: enModelManagement,
      events: enEvents,
      settings: enSettings,
      billing: enBilling,
      help: enHelp,
      about: enAbout,
      apiKeys: enApiKeys,
      access: enAccess,
      endpoints: enEndpoints,
      workbench: enWorkbench,
      setup: enSetup,
      usage: enUsage
    }
  }
}

function resolveInitialLanguage(): 'zh' | 'en' {
  if (typeof window === 'undefined') {
    return 'zh'
  }

  // 存储被禁用时访问 window.localStorage 会抛 —— 与键不存在一样落回 zh。
  try {
    const stored = window.localStorage.getItem(storageKeys.language)
    if (stored === 'zh' || stored === 'en') {
      return stored
    }
  } catch {
    return 'zh'
  }

  return 'zh'
}

function persistLanguage(language: string) {
  if (typeof window === 'undefined') {
    return
  }

  const normalized = language.toLowerCase().startsWith('zh') ? 'zh' : 'en'
  try {
    window.localStorage.setItem(storageKeys.language, normalized)
  } catch {
    // 存储不可用:语言仅在当前会话生效
  }
}

if (!i18n.isInitialized) {
  i18n.use(initReactI18next).init({
    resources,
    lng: resolveInitialLanguage(),
    fallbackLng: 'en',
    interpolation: {
      escapeValue: false
    }
  })

  i18n.on('languageChanged', persistLanguage)
  persistLanguage(i18n.language)
}

export default i18n
