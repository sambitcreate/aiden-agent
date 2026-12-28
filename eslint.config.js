import js from "@eslint/js";
import tsParser from "@typescript-eslint/parser";
import tsPlugin from "@typescript-eslint/eslint-plugin";
import reactHooksPlugin from "eslint-plugin-react-hooks";
import globals from "globals";

const SUPPRESSION_DIRECTIVE_PATTERN =
  /^(eslint-disable(?:-next-line|-line)?|@ts-(?:ignore|expect-error|nocheck))(?=$|[\s:,])/u;
const NON_EXPLANATORY_DIRECTIVE_PATTERN =
  /^(?:eslint-(?:disable|enable)(?:-next-line|-line)?|@ts-(?:ignore|expect-error|nocheck))(?=$|[\s:,])/u;

function hasInlineSuppressionReason(commentText, directive) {
  const rest = commentText.slice(directive.length);
  const match = /(?:^|\s)--\s*(\S.*)$/su.exec(rest);
  return match !== null && match[1].trim().length > 0;
}

function isExplanatorySuppressionComment(comment) {
  const trimmed = comment.value.trim();
  if (trimmed.length === 0) return false;
  return !NON_EXPLANATORY_DIRECTIVE_PATTERN.test(trimmed);
}

const requireSuppressionReasonRule = {
  meta: {
    type: "problem",
    docs: {
      description: "Require an explicit reason on eslint-disable and @ts-* suppression directives.",
    },
    schema: [],
    messages: {
      missingReason:
        'Suppression directive "{{directive}}" must include a reason (add "-- <reason>" or an explanatory comment on the line above).',
    },
  },
  create(context) {
    const sourceCode = context.sourceCode;
    return {
      Program() {
        const comments = sourceCode.getAllComments();
        for (let index = 0; index < comments.length; index += 1) {
          const comment = comments[index];
          const trimmed = comment.value.trim();
          const match = SUPPRESSION_DIRECTIVE_PATTERN.exec(trimmed);
          if (!match) continue;

          const directive = match[1];
          if (hasInlineSuppressionReason(trimmed, directive)) continue;

          const previousLine = comment.loc.start.line - 1;
          const hasPrecedingExplanation = comments.some(
            (candidate) =>
              candidate !== comment &&
              candidate.loc.end.line === previousLine &&
              isExplanatorySuppressionComment(candidate),
          );
          if (hasPrecedingExplanation) continue;

          context.report({
            loc: comment.loc,
            messageId: "missingReason",
            data: { directive },
          });
        }
      },
    };
  },
};

const aidenPlugin = {
  rules: {
    "require-suppression-reason": requireSuppressionReasonRule,
  },
};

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

const reactLegacyRefRestrictions = [
  {
    selector: reactLegacyRefSelectors("forwardRef", { includeRuntime: true }),
    message:
      "Accept `ref` directly as a prop in React 19 instead of wrapping components in `forwardRef`.",
  },
  {
    selector: reactLegacyRefSelectors("ElementRef"),
    message:
      "Use `React.ComponentPropsWithRef` or `React.ComponentRef` instead of deprecated `ElementRef`.",
  },
  {
    selector: reactLegacyRefSelectors("MutableRefObject"),
    message: "Use `React.RefObject` instead of deprecated `MutableRefObject` in React 19.",
  },
];

const rawResizeObserverRestriction = {
  selector: [
    "NewExpression[callee.type='Identifier'][callee.name='ResizeObserver']",
    "NewExpression[callee.type='MemberExpression'][callee.object.type='Identifier'][callee.object.name=/^(window|globalThis|self)$/][callee.computed=false][callee.property.type='Identifier'][callee.property.name='ResizeObserver']",
    "NewExpression[callee.type='MemberExpression'][callee.object.type='Identifier'][callee.object.name=/^(window|globalThis|self)$/][callee.computed=true][callee.property.type='Literal'][callee.property.value='ResizeObserver']",
  ].join(", "),
  message:
    "Use `observeResize` from `renderer/lib/observe-resize` instead of constructing a raw `ResizeObserver` so resize updates batch inside `flushSync` before paint.",
};

const tsRecommendedRules = Object.assign(
  {},
  ...tsPlugin.configs["flat/recommended"].map((config) => config.rules ?? {}),
);

export default [
  {
    ignores: [
      "bench/**",
      "build/**",
      "release/**",
      "android/**/build/**",
      "node_modules/**",
      ".memory/**",
      ".papercuts/**",
      ".agents/**",
      "resources/generative-ui/**",
      "packages/cli/dist/**",
      "website/**",
      "dist/**",
      "**/node_modules/**",
    ],
  },
  js.configs.recommended,
  {
    plugins: { aiden: aidenPlugin },
    rules: {
      "aiden/require-suppression-reason": "error",
    },
  },
  {
    files: ["*.js", "**/*.mjs"],
    // Next.js component-card shims run in the browser, not Node.
    ignores: ["resources/design-board-runner/shims/**"],
    languageOptions: {
      globals: { ...globals.node },
    },
  },
  {
    files: ["**/*.cjs"],
    languageOptions: {
      sourceType: "commonjs",
      globals: { ...globals.node, ...globals.commonjs },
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
      ...tsRecommendedRules,
      "no-unused-vars": "off",
      "@typescript-eslint/no-unused-vars": [
        "error",
        { argsIgnorePattern: "^_", varsIgnorePattern: "^_" },
      ],
      "no-undef": "off",
    },
  },
  {
    files: ["renderer/**/*.{ts,tsx}"],
    plugins: {
      "react-hooks": reactHooksPlugin,
    },
    rules: {
      "react-hooks/rules-of-hooks": "error",
      "react-hooks/exhaustive-deps": "warn",
      "no-restricted-syntax": [
        "error",
        ...reactLegacyRefRestrictions,
        rawResizeObserverRestriction,
      ],
    },
  },
  {
    files: ["renderer/lib/observe-resize.ts"],
    rules: {
      "no-restricted-syntax": ["error", ...reactLegacyRefRestrictions],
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
    // The desktop and CLI MCP client is Pi's (`@earendil-works/pi-mcp`). The official
    // SDK stays only for code that hosts MCP servers (the ACP bridge).
    files: ["main/**/*.{ts,tsx,mjs}", "renderer/**/*.{ts,tsx}", "packages/cli/**/*.{ts,tsx,mjs}"],
    ignores: ["main/services/acp/**"],
    rules: {
      "no-restricted-imports": [
        "error",
        {
          patterns: [
            {
              group: ["@modelcontextprotocol/sdk/client", "@modelcontextprotocol/sdk/client/*"],
              message:
                "Use Pi's MCP client (@earendil-works/pi-mcp) for MCP client code. The SDK is only for hosting MCP servers.",
            },
            {
              group: ["posthog-js", "posthog", "@posthog/*"],
              message:
                "Do not import an analytics SDK, feature flags, or replay; main/services/analytics owns product analytics.",
            },
          ],
        },
      ],
    },
  },
  {
    files: ["main/platform.ts"],
    rules: {
      "no-console": "off",
    },
  },
];
