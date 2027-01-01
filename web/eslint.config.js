import js from '@eslint/js'
import pluginQuery from '@tanstack/eslint-plugin-query'
import { defineConfig, globalIgnores } from 'eslint/config'
import jsxA11y from 'eslint-plugin-jsx-a11y'
import reactHooks from 'eslint-plugin-react-hooks'
import reactRefresh from 'eslint-plugin-react-refresh'
import globals from 'globals'
import tseslint from 'typescript-eslint'

// ADR-009: only MIT TipTap packages.
const noTiptapPro = {
  group: ['@tiptap-pro/*'],
  message: 'Paid TipTap packages are not allowed (ADR-009).',
}
// A schema built before Zod's eval-free config probes `new Function`, which the CSP blocks.
const noDirectZod = {
  regex: '^zod(/|$)',
  message: "Import z from '@/lib/zod': it turns off Zod's eval probe, which the CSP blocks (ADR-056).",
}

export default defineConfig([
  globalIgnores([
    'dist',
    'src/api/schema.gen.ts',
    'src/modules/rag/api/schema.gen.ts',
    'src/kinds/meta.gen.ts',
    'src/routeTree.gen.ts',
    'playwright-report',
    'test-results',
    'public/theme-init.js',
  ]),
  {
    files: ['**/*.{ts,tsx}'],
    extends: [
      js.configs.recommended,
      tseslint.configs.recommendedTypeChecked,
      reactHooks.configs.flat.recommended,
      jsxA11y.flatConfigs.recommended,
      pluginQuery.configs['flat/recommended'],
      reactRefresh.configs.vite,
    ],
    languageOptions: {
      globals: globals.browser,
      parserOptions: { projectService: true, tsconfigRootDir: import.meta.dirname },
    },
    rules: {
      // INV-7: content is data, never HTML.
      'no-restricted-syntax': [
        'error',
        {
          selector: "JSXAttribute[name.name='dangerouslySetInnerHTML']",
          message: 'Never render content as HTML (INV-7).',
        },
        {
          selector: "Property[key.name='dangerouslySetInnerHTML']",
          message: 'Never render content as HTML (INV-7).',
        },
        {
          selector: 'AssignmentExpression[left.property.name=/^(innerHTML|outerHTML)$/]',
          message: 'Never write HTML strings into the DOM (INV-7).',
        },
        {
          selector: 'CallExpression[callee.property.name=/^(insertAdjacentHTML|write|writeln)$/]',
          message: 'Never write HTML strings into the DOM (INV-7).',
        },
        // <Trans> parses its values, defaults and children as markup: content (a title, a label)
        // must never get there. It takes `i18nKey` and `components`; content is a component's child.
        {
          selector:
            "JSXOpeningElement[name.name='Trans'] > JSXAttribute[name.name=/^(values|tOptions|defaults)$/]",
          message:
            '<Trans> parses values as markup: render content as a React child of a component instead (INV-7).',
        },
        {
          selector: "JSXElement[openingElement.name.name='Trans'][children.length>0]",
          message:
            '<Trans> parses its children as markup: keep it self-closing and render content as a React child of a component (INV-7).',
        },
      ],
      // TanStack Router's control flow throws redirect() / notFound() objects by design.
      '@typescript-eslint/only-throw-error': [
        'error',
        {
          allow: [
            { from: 'package', package: '@tanstack/router-core', name: 'Redirect' },
            { from: 'package', package: '@tanstack/router-core', name: 'NotFoundError' },
          ],
        },
      ],
      'no-restricted-imports': ['error', { patterns: [noTiptapPro, noDirectZod] }],
    },
  },
  {
    // The one module that may import Zod: it switches it to its eval-free mode first.
    files: ['src/lib/zod.ts'],
    rules: { 'no-restricted-imports': ['error', { patterns: [noTiptapPro] }] },
  },
  {
    // TanStack Router route files export `Route`; the router plugin handles their hot reload.
    // Route files and editor extensions export route/extension objects next to their components.
    files: ['src/routes/**/*.tsx', 'src/editor/**/*.tsx'],
    rules: { 'react-refresh/only-export-components': 'off' },
  },
  {
    files: [
      'e2e/**/*.ts',
      'e2e-assistant/**/*.ts',
      'e2e-perf/**/*.ts',
      'e2e-rag/**/*.ts',
      'e2e-rag-assistant/**/*.ts',
      'e2e-rag-install/**/*.ts',
      'e2e-updates/**/*.ts',
      'playwright.assistant.config.ts',
      'playwright.config.ts',
      'playwright.perf.config.ts',
      'playwright.rag.config.ts',
      'playwright.rag-assistant.config.ts',
      'playwright.rag-install.config.ts',
      'playwright.updates.config.ts',
      'vite.config.ts',
    ],
    languageOptions: { globals: globals.node },
  },
  {
    // The fakes of the end-to-end tests (the RAG service, GitHub's releases, Ollama): plain Node, no
    // TypeScript.
    files: ['e2e-assistant/**/*.mjs', 'e2e-rag/**/*.mjs', 'e2e-rag-install/**/*.mjs', 'e2e-updates/**/*.mjs'],
    extends: [js.configs.recommended],
    languageOptions: { globals: globals.node },
  },
])
