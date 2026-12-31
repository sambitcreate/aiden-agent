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

const COMPONENT_OR_HOOK_NAME_RE = /^(?:[A-Z]|use[A-Z0-9])/;
const HOOK_CALL_NAME_RE = /^use[A-Z0-9]/;
const PASCAL_CASE_NAME_RE = /^[A-Z]/;

function getReactFunctionName(node) {
  if (node.id && node.id.type === "Identifier") return node.id.name;
  const parent = node.parent;
  if (parent && parent.type === "VariableDeclarator" && parent.id.type === "Identifier") {
    return parent.id.name;
  }
  if (
    parent &&
    parent.type === "CallExpression" &&
    parent.parent &&
    parent.parent.type === "VariableDeclarator" &&
    parent.parent.id.type === "Identifier"
  ) {
    return parent.parent.id.name;
  }
  return null;
}

function isHookCallExpression(node) {
  if (!node || node.type !== "CallExpression") return false;
  const { callee } = node;
  if (callee.type === "Identifier") {
    return HOOK_CALL_NAME_RE.test(callee.name);
  }
  if (
    callee.type === "MemberExpression" &&
    !callee.computed &&
    callee.object.type === "Identifier" &&
    PASCAL_CASE_NAME_RE.test(callee.object.name) &&
    callee.property.type === "Identifier"
  ) {
    return HOOK_CALL_NAME_RE.test(callee.property.name);
  }
  return false;
}

function branchEndsInThrow(node) {
  if (!node) return false;
  if (node.type === "ThrowStatement") return true;
  if (node.type === "BlockStatement") {
    return statementsEndInThrow(node.body);
  }
  return false;
}

function statementsEndInThrow(statements) {
  if (!statements || statements.length === 0) return false;
  return branchEndsInThrow(statements[statements.length - 1]);
}

function hasConditionalThrowBranch(stmt) {
  if (!stmt) return false;
  if (stmt.type === "IfStatement") {
    return (
      branchEndsInThrow(stmt.consequent) ||
      hasConditionalThrowBranch(stmt.consequent) ||
      branchEndsInThrow(stmt.alternate) ||
      hasConditionalThrowBranch(stmt.alternate)
    );
  }
  if (stmt.type === "SwitchStatement") {
    return stmt.cases.some((switchCase) => statementsEndInThrow(switchCase.consequent));
  }
  if (stmt.type === "BlockStatement") {
    return stmt.body.some((child) => hasConditionalThrowBranch(child));
  }
  return false;
}

function collectHookCallsInSubtree(node, visitorKeys, out) {
  if (!node || typeof node !== "object") return;
  if (
    node.type === "FunctionDeclaration" ||
    node.type === "FunctionExpression" ||
    node.type === "ArrowFunctionExpression"
  ) {
    return;
  }
  if (isHookCallExpression(node)) {
    out.push(node);
  }
  const keys = visitorKeys[node.type] ?? [];
  for (const key of keys) {
    const value = node[key];
    if (Array.isArray(value)) {
      for (const item of value) {
        collectHookCallsInSubtree(item, visitorKeys, out);
      }
    } else if (value && typeof value.type === "string") {
      collectHookCallsInSubtree(value, visitorKeys, out);
    }
  }
}

const noHooksAfterConditionalThrowRule = {
  meta: {
    type: "problem",
    docs: {
      description:
        "Disallow calling React hooks after an if/switch branch that conditionally throws.",
    },
    schema: [],
  },
  create(context) {
    const { visitorKeys } = context.sourceCode;
    function checkFunction(node) {
      const name = getReactFunctionName(node);
      if (!name || !COMPONENT_OR_HOOK_NAME_RE.test(name)) return;
      if (!node.body || node.body.type !== "BlockStatement") return;
      let seenConditionalThrow = false;
      for (const stmt of node.body.body) {
        if (seenConditionalThrow) {
          const hookCalls = [];
          collectHookCallsInSubtree(stmt, visitorKeys, hookCalls);
          for (const hookCall of hookCalls) {
            context.report({
              node: hookCall,
              message:
                "React Hook must not be called after a conditional `throw` guard. Call hooks unconditionally before throwing.",
            });
          }
        } else if (hasConditionalThrowBranch(stmt)) {
          seenConditionalThrow = true;
        }
      }
    }
    return {
      FunctionDeclaration: checkFunction,
      FunctionExpression: checkFunction,
      ArrowFunctionExpression: checkFunction,
    };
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
      "rust/target/**",
      // Browser scripts the Rust app embeds: built or vendored output, not source.
      "rust/crates/aiden-browser/assets/*.js",
      "rust/crates/aiden-design-canvas/resources/*.{js,mjs}",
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
    // Rust port fixture generators (Node scripts). Some name their globals in a `/* global */`
    // header, which must not count as a redeclaration; byte-fixture templates hold deliberate
    // irregular whitespace; `_` names follow the repo's unused-variable convention.
    files: [
      "rust/tools/ts-fixtures/**/*.mjs",
      "rust/tools/reference-shots/**/*.mjs",
      "rust/apps/*/tests/fixtures/**/*.mjs",
    ],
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
      "aiden-react-hooks": {
        rules: {
          "no-hooks-after-conditional-throw": noHooksAfterConditionalThrowRule,
        },
      },
    },
    rules: {
      "react-hooks/rules-of-hooks": "error",
      "react-hooks/exhaustive-deps": "error",
      "aiden-react-hooks/no-hooks-after-conditional-throw": "error",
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
