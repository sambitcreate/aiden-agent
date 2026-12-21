# Aiden Website (`chatwithaiden.com`)

Self-contained static-prerendered React + Vite site for Aiden, deployed to Cloudflare Workers Static Assets from this monorepo without coupling dependencies or CI to the desktop, mobile, or CLI apps.

## Local Preview

```bash
cd website
npm ci
npm run dev
```

Open `http://127.0.0.1:5173/`.

## Verification

```bash
cd website
npm test
npm run build
npm run check:worker
```

Note: root `.githooks/pre-push` still runs `npm run verify:static` on push, while website tests and static builds run locally with the commands above and automatically in `.github/workflows/website.yml`.

## Downloads & `download-redirect`

The website links to Aiden Agent's stable GitHub Release alias:

```text
https://github.com/sambitcreate/aiden-agent/releases/latest/download/Aiden-Agent-Beta-arm64.dmg
```

Do not copy a versioned DMG into the site or replace that URL during a release. GitHub advances the alias only after the signed and notarized release is public.

Older pages and bookmarks may use `https://download.chatwithaiden.com/Aiden-Agent-Beta.dmg`. The Cloudflare Worker in `cloudflare/download-redirect/` responds with a `307` redirect to the same stable GitHub Release alias for `/`, `/Aiden-Agent-Beta.dmg`, and `/Aiden-Agent-Beta-arm64.dmg` (and `404` for unknown paths). Its Workers Route sits in front of the `aiden-agent-downloads` R2 custom domain; falling back to the R2 object is a manual rollback operation that requires removing or disabling the `download.chatwithaiden.com/*` Worker route in Cloudflare.

## Cloudflare Deployment & GitHub Actions

`.github/workflows/website.yml` runs only when files under `website/**` or `.github/workflows/website.yml` change:

- **Pull requests (same-repo branches)**: runs `npm test`, `npm run build`, and `npm run check:worker` without Cloudflare secrets, then deploys an isolated Cloudflare Worker Preview (`wrangler preview --worker-name aiden-website --name "pr-<number>"`) using a separately installed pinned Wrangler binary and posts/updates a sticky PR comment with the preview URL. Closing or merging the PR triggers `.github/workflows/website-preview-cleanup.yml`, which checks for that preview comment and deletes `pr-<number>` even if website edits were reverted before close. Note that `workers.dev` preview URLs are public unless gated with Cloudflare Access.
- **Merges to `main`**: runs tests and build, deploys `aiden-website` to Cloudflare Workers (`npm run deploy`), and also deploys `aiden-agent-download-redirect` (`npm run deploy:download-redirect`) whenever `website/cloudflare/download-redirect/**` changed (or on ambiguous/force pushes and manual dispatch with `deploy_download_redirect=true`).

### Required GitHub Secrets / Environments

Configure in repository Settings → Secrets and variables → Actions:

- `CLOUDFLARE_API_TOKEN` — Account API token with `Workers Scripts: Edit` and `Workers Routes: Edit` (plus `Zone: Read` for `chatwithaiden.com` custom domain binding)
- `CLOUDFLARE_ACCOUNT_ID` — Cloudflare account ID

Recommended scoping: store preview credentials in the `website-preview` environment (or repo secrets) and production credentials in the `website-production` environment restricted to `main`.

### Cutover from Netlify

`wrangler.jsonc` ships with `routes` commented out so the initial merge to `main` safely deploys to `workers.dev` without colliding with the live Netlify DNS record:

1. Merge to `main` and verify the `aiden-website.<subdomain>.workers.dev` deployment (`/`, `/a-day-with-aiden`, `/privacy`, `/terms`, `/404`, `/pricing.md`, `/llms.txt`, `/sitemap.xml`, and `curl -I` response headers).
2. Remove the existing Netlify A/CNAME DNS record for `chatwithaiden.com` in Cloudflare DNS.
3. Uncomment the `"routes"` block in `website/wrangler.jsonc` (`{ "pattern": "chatwithaiden.com", "custom_domain": true }`) and merge to `main` — Cloudflare automatically binds `chatwithaiden.com` and provisions TLS.
4. Add a Cloudflare Redirect Rule for `www.chatwithaiden.com/*` → `https://chatwithaiden.com/$1` (`301`).
5. Verify `https://chatwithaiden.com/` and `https://download.chatwithaiden.com/Aiden-Agent-Beta.dmg`, then disconnect Netlify and archive `sambitcreate/aiden-website`.

## Project Layout

- `index.html` is the Vite HTML shell.
- `wrangler.jsonc` configures Cloudflare Workers Static Assets (`dist/`, `drop-trailing-slash`, `404-page`, `previews: {}`).
- `public/_headers` sets CSP, HSTS, security headers on `/*`, and 1-year `immutable` caching strictly on Vite's fingerprinted `/assets/*.js` and `/assets/*.css` bundles (leaving HTML routes and unhashed images on Cloudflare's default revalidating cache).
- `scripts/prerender.mjs` prerenders every route in `src/content.ts` into static HTML under `dist/`.
- `scripts/parse-wrangler-preview-url.mjs` extracts preview URLs from Wrangler's structured `WRANGLER_OUTPUT_FILE_PATH` NDJSON output.
- `cloudflare/download-redirect/` holds the `download.chatwithaiden.com` redirect Worker and its Node tests.
- `src/` contains the React app, hooks, content, SEO metadata, styles, and the interactive `/a-day-with-aiden` tour.
- `public/assets/` holds the illustrated backdrop, social preview, provider logos, and WebP app screenshots (`licenses/android-device-art-APACHE-2.0.txt` covers the Pixel 10 Pro device frame).
