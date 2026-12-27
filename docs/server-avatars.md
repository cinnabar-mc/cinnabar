# Give your server an avatar

Add one response header to your successful NetherNet `GET /v1/join` status response.
Keep the JSON body unchanged.

```http
Avatar: https://example.com/logo.png
```

Use a square PNG or JPEG. We recommend 256 × 256 pixels. Host the image at a public
HTTPS URL. A relative URL such as `/logo.png` resolves against the endpoint that answered,
so it works only when that endpoint uses HTTPS. Keep the full URL within 2,048 bytes.

For Caddy, add the header in your site block.

```caddyfile
header /v1/join Avatar https://example.com/logo.png
```

For nginx, add it in the `location` that serves `/v1/join`.

```nginx
add_header Avatar https://example.com/logo.png;
```

Cinnabar shows the avatar beside your server in the player's saved list. It caches images
by URL and keeps the first accepted URL for each saved address until restart. To change
the image, publish it at a new URL and update the header.
