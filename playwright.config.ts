import { defineConfig } from '@playwright/test'

const DESKTOP_VIEWPORT = { width: 1440, height: 1200 }
const NARROW_VIEWPORT = { width: 390, height: 844 }

/**
 * Visual coverage matrix.
 *
 * `desktop-zh` is the canonical project: it runs every spec (core/hardening
 * included), so CI (`test:e2e:web:core` / `:hardening`) still runs behavior
 * suites exactly once. The three non-canonical projects are restricted via
 * `testMatch` to `visual*.spec.ts` only — they never re-run behavior suites,
 * keeping CI time unchanged. Within visual specs, `grepInvert` excludes the
 * desktop-zh-only `@overlay-only` (full overlay sweep) from the other projects.
 * The seeded `@data` suite runs in desktop-zh plus desktop-en and narrow-zh so
 * populated baselines cover the English and mobile risks; narrow-en keeps the
 * shell-only matrix to bound runtime, and the dark `@data` captures skip
 * themselves outside the canonical project.
 *
 * `snapshotPathTemplate` encodes both the default platform and the project
 * name, e.g. `dashboard-page-darwin-desktop-zh.png`. Baselines are captured
 * inside one pinned Playwright container for Linux CI and regenerated on
 * developers' machines for the local platform, so font/render differences
 * never get hidden behind a loose diff tolerance.
 */
export default defineConfig({
  testDir: './tests/playwright',
  timeout: 120_000,
  expect: {
    timeout: 15_000,
  },
  fullyParallel: false,
  workers: 1,
  snapshotPathTemplate:
    '{snapshotDir}/{testFileDir}/{testFileName}-snapshots/{arg}-{platform}-{projectName}.png',
  use: {
    headless: true,
    trace: 'retain-on-failure',
  },
  projects: [
    {
      name: 'desktop-zh',
      use: { viewport: DESKTOP_VIEWPORT, colorScheme: 'light' },
      metadata: { locale: 'zh' },
    },
    {
      name: 'desktop-en',
      testMatch: /visual.*\.spec\.ts$/,
      grepInvert: /@overlay-only/,
      use: { viewport: DESKTOP_VIEWPORT, colorScheme: 'light' },
      metadata: { locale: 'en' },
    },
    {
      name: 'narrow-zh',
      testMatch: /visual.*\.spec\.ts$/,
      grepInvert: /@overlay-only/,
      use: { viewport: NARROW_VIEWPORT, colorScheme: 'light' },
      metadata: { locale: 'zh' },
    },
    {
      name: 'narrow-en',
      testMatch: /visual.*\.spec\.ts$/,
      grepInvert: /@overlay-only|@data/,
      use: { viewport: NARROW_VIEWPORT, colorScheme: 'light' },
      metadata: { locale: 'en' },
    },
  ],
})
