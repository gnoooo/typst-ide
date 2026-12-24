// ESLint of the frontend (`npm run lint`, run by `./manage.sh check` and the
// CI). The recommended rules: they catch undefined names, unused code and
// mistakes, not style. The formatting is left as it is.
import js from '@eslint/js';
import globals from 'globals';

export default [
    { ignores: ['dist/', 'node_modules/', 'public/'] },
    js.configs.recommended,
    {
        linterOptions: { reportUnusedDisableDirectives: 'error' },
        rules: {
            // `catch {}` ignores an error on purpose (a best-effort step).
            'no-empty': ['error', { allowEmptyCatch: true }],
            // `_name` marks what is unused on purpose (an argument kept for
            // its position, for example).
            'no-unused-vars': ['error', {
                argsIgnorePattern: '^_',
                varsIgnorePattern: '^_',
                caughtErrorsIgnorePattern: '^_',
            }],
        },
    },
    // The app, in the webview.
    {
        files: ['src/**/*.js'],
        languageOptions: { globals: globals.browser },
    },
    // Tests run in Node, with the browser objects they fake.
    {
        files: ['tests/**/*.js'],
        languageOptions: { globals: { ...globals.node, ...globals.browser } },
    },
    // Build configuration.
    {
        files: ['*.config.js', '*.config.mjs'],
        languageOptions: { globals: globals.node },
    },
    {
        files: ['*.cjs'],
        languageOptions: { sourceType: 'commonjs', globals: globals.node },
    },
];
