## Caching strategy

Previous discussion: https://github.com/iftechfoundation/ifarchive-unbox/issues/67

1. We can do super fast `If-Modified-Since` checks since we store the timestamps for all files in memory. So `Last-Modified` headers should be sent for any response for a valid archive file.
2. In general we say that responses can be cached for 5 minutes.
3. Things that can be cached for a year:
    - Invalid requests (ex non-ifarchive.org domain)
    - Redirects to subdomains for unsafe HTML files
    - Files with `?lastmod`