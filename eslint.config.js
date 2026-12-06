import js from "@eslint/js";
import tsParser from "@typescript-eslint/parser";
import tsPlugin from "@typescript-eslint/eslint-plugin";
import globals from "globals";

const reactLegacyRefSelectors = (name, { includeRuntime = false } = {}) => {
  const selectors = [
    `ImportDeclaration[source.value='react'] ImportSpecifier[imported.name='${name}']`,
    `ExportNamedDeclaration[source.value='react'] ExportSpecifier[local.name='${name}']`,
    `TSQualifiedName[left.name='React'][right.name='${name}']`,
    `TSImportType[source.value='react'][qualifier.name='${name}']`,
  ];
  if (includeRuntime) {
    selectors.push(
      `MemberExpression[object.name='React'][computed=false][property.name='${name}']`,
      `MemberExpression[object.name='React'][computed=true][property.value='${name}']`,
      `VariableDeclarator[init.name='React'] > ObjectPattern > Property[computed=false][key.name='${name}']`,
      `VariableDeclarator[init.name='React'] > ObjectPattern > Property[computed=true][key.value='${name}']`,
    );
  }
  return selectors.join(", ");
};

export default [
  {
    ignores: [
      "build/**",
      "release/**",
      "android/**/build/**",
      "node_modules/**",
      ".memory/**",
      ".papercuts/**",
      ".agents/**",
      "resources/generative-ui/**",
      "packages/cli/dist/**",
      "rust/target/**",
      "**/node_modules/**",
    ],
  },
  js.configs.recommended,
  {
    files: [
      "scripts/aiden-remote-*.mjs",
      "packages/cli/**/*.mjs",
      "scripts/ios-asc-monitor*.mjs",
      "scripts/ios-live-activity-process-proof*.mjs",
      "scripts/vendor-generative-ui-libs.mjs",
      "tests/fixtures/**/*.mjs",
    ],
    languageOptions: {
      globals: { ...globals.node },
    },
  },
  {
    // Rust port fixture generators (Node scripts). Some name their globals in a `/* global */`
    // header, which must not count as a redeclaration; byte-fixture templates hold deliberate
    // irregular whitespace; `_` names follow the repo's unused-variable convention.
    files: ["rust/tools/ts-fixtures/**/*.mjs"],
    languageOptions: {
      globals: { ...globals.node },
    },
    rules: {
      "no-redeclare": ["error", { builtinGlobals: false }],
      "no-irregular-whitespace": ["error", { skipStrings: true, skipTemplates: true }],
      "no-unused-vars": ["error", { argsIgnorePattern: "^_", varsIgnorePattern: "^_" }],
    },
  },
  {
    files: ["**/*.{ts,tsx,mts,cts}"],
    languageOptions: {
      parser: tsParser,
      parserOptions: { ecmaVersion: "latest", sourceType: "module", ecmaFeatures: { jsx: true } },
      globals: { ...globals.browser, ...globals.node },
    },
    plugins: { "@typescript-eslint": tsPlugin },
    rules: {
      "no-unused-vars": "off",
      "@typescript-eslint/no-unused-vars": ["error", { argsIgnorePattern: "^_", varsIgnorePattern: "^_" }],
      "no-undef": "off"
    },
  },
  {
    files: ["renderer/**/*.{ts,tsx}"],
    rules: {
      "no-restricted-syntax": [
        "error",
        {
          selector: reactLegacyRefSelectors("forwardRef", { includeRuntime: true }),
          message: "Accept `ref` directly as a prop in React 19 instead of wrapping components in `forwardRef`.",
        },
        {
          selector: reactLegacyRefSelectors("ElementRef"),
          message: "Use `React.ComponentPropsWithRef` or `React.ComponentRef` instead of deprecated `ElementRef`.",
        },
        {
          selector: reactLegacyRefSelectors("MutableRefObject"),
          message: "Use `React.RefObject` instead of deprecated `MutableRefObject` in React 19.",
        },
      ],
    },
  },
  {
    files: ["main/**/*.{ts,tsx}"],
    ignores: ["main/**/*.test.{ts,tsx}", "main/platform.ts"],
    rules: {
      "no-console": "error",
    },
  },
  {
    // The desktop MCP client is Pi's (`@earendil-works/pi-mcp`). The official
    // SDK stays only for code that hosts MCP servers (the ACP bridge).
    files: ["main/**/*.{ts,tsx,mjs}", "renderer/**/*.{ts,tsx}"],
    ignores: ["main/services/acp/**"],
    rules: {
      "no-restricted-imports": ["error", {
        patterns: [{
          group: ["@modelcontextprotocol/sdk/client", "@modelcontextprotocol/sdk/client/*"],
          message: "Use Pi's MCP client (@earendil-works/pi-mcp) for MCP client code. The SDK is only for hosting MCP servers.",
        }, {
          group: ["posthog-js", "posthog", "@posthog/*"],
          message: "Do not import an analytics SDK, feature flags, or replay; main/services/analytics owns product analytics.",
        }],
      }],
    },
  },
  {
    files: ["main/platform.ts"],
    rules: {
      "no-console": "off",
    },
  },
];
