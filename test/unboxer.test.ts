import fs from 'fs'
import request from 'supertest'
import {Response} from 'supertest'
import {assert, describe, test} from 'vitest'

import {setup} from './setup.ts'

setup({
    archive_url: 'http://mock_ifarchive:81/',
    cache: {
        // This size is carefully calibrated for the cache eviction test
        max_size: 4200000,
    },
    domain: 'localhost',
    index: {
        index_url: 'http://mock_ifarchive:81/indexes/Master-Index.xml',
        recheck_key: 'key',
    },
    open_file_of_same_type: true,
    subdomains: true,
})

const server = request('http://localhost:80')
// Nginx can answer conditional requests itself. Exercise the app directly too.
const appGet = (path: string, host = 'localhost') => request('http://127.0.0.1:18080').get(path).set('Host', host)
// It doesn't actually matter which subdomain we use, so we can use the same one for different zips
const subdomain_server = request('http://23trpo9d1a.localhost:80')
const mock_ifarchive_server = request('http://localhost:81')

const proxy_delay = () => new Promise(resolve => setTimeout(resolve, 2500))

async function fill_cache() {
    await appGet('/?url=/if-archive/games/twine/esthers.zip&cache-test').expect(200)
    await appGet('/?url=/if-archive/games/twine/empyreum.zip&cache-test').expect(200)
}

// To start a slow request we trigger the download then wrap it in another promise
function start_slow_request(url: string): Promise<Response> {
    return new Promise((resolve, reject) => appGet(url).then(res => {
        if (res.ok) {resolve(res)}
        else {reject(res)}
    }).catch(reject))
}

async function update_master_index(update_etag = true) {
    if (update_etag) {
        await update_master_index_etag()
    }
    return server.post('/?recheck_index').type('form').send({key: 'key'}).expect(200)
}

let master_index_etag_version = 1
async function update_master_index_etag() {
    return mock_ifarchive_server.get(`/configure?op=master_index_etag&val=${master_index_etag_version++}`).expect(200)
}

function test_cached_files(files: Array<string>) {
    return fs.readdirSync('data/cache/').filter(file => {
        for (const testfile of files) {
            if (file.startsWith(testfile)) {
                return true
            }
        }
    }).length
}

describe('Homepage and indexes', () => {
    test('/', async () => {
        await server.get('/')
        .expect(200)
        .expect('Access-Control-Allow-Origin', '*')
        .expect('Cache-Control', 'max-age=1')
        .expect('Content-Encoding', /gzip/)
        .expect('Content-Type', /html/)
        .expect(/IF Archive Unboxing Service/)
    })

    test('.zip (filfre.zip)', async () => {
        await server.get('/?url=/if-archive/infocom/interpreters/filfre/filfre.zip')
        .expect(200)
        .expect('Cache-Control', 'max-age=1')
        .expect('Content-Type', /html/)
        .expect('ETag', /"\w+:\w+"/)
        .expect(/filfre\.exe/)
    })

    test('Index trims spaces around URL', async () => {
        await server.get('/?url=+https://www.ifarchive.org/if-archive/infocom/interpreters/filfre/filfre.zip+')
        .expect(200)
        .expect('Cache-Control', 'max-age=1')
        .expect('Content-Type', /html/)
        .expect('ETag', /"\w+:\w+"/)
        .expect(/filfre\.exe/)
    })

    test('JSON (filfre.zip)', async () => {
        await server.get('/?url=/if-archive/infocom/interpreters/filfre/filfre.zip&json')
        .expect(200)
        .expect('Cache-Control', 'max-age=1')
        .expect('Content-Type', /json/)
        .expect({
            files: ["Filfre.html", "bass.dll", "beyzork.fon", "filfre.exe", "filfre.ico", "helpers.ini",
                "unicode1.dat", "unicode2.dat", "unicode3.dat", "unicode4.dat", "verbs1.ini", "verbs2.ini"],
            "hash": "0ia9p4q5q4",
        })
    })

    test('Index encodes URL-unsafe characters', async () => {
        await server.get('/?url=/if-archive/games/pc/spanish/zoo.zip')
        .expect(200)
        .expect('Content-Type', /html/)
        .expect(/<a href="\/0impc5w62r\/G%23ZOO\.0">G#ZOO\.0<\/a>/)

        await server.get('/?url=/if-archive/games/ink/A Woman\'s Duty.zip')
        .expect(200)
        .expect('Content-Type', /html/)
        .expect(/<a href="\/\/26kcyupiop.localhost\/26kcyupiop\/A%20Woman%27s%20Duty\/index.html">A Woman&#x27;s Duty\/index\.html<\/a>/)
    })

    test('Index handles symlinked files (eliza.zip)', async () => {
        await server.get('/?url=/if-archive/games/zcode/eliza.zip')
        .expect(200)
        .expect('Content-Type', /html/)
        .expect(/<link rel="canonical" href="\/\/localhost\/\?url=\/if-archive\/games\/source\/inform\/eliza\.zip">/)
        .expect(/Contents of <a href="https:\/\/ifarchive.org\/if-archive\/games\/source\/inform\/eliza\.zip">games\/source\/inform\/eliza\.zip<\/a>/)
    })

    test('Index handles symlinked folders (filfre.zip)', async () => {
        await server.get('/?url=/if-archive/interpreters-infocom-zcode/filfre/filfre.zip')
        .expect(200)
        .expect('Content-Type', /html/)
        .expect(/<link rel="canonical" href="\/\/localhost\/\?url=\/if-archive\/infocom\/interpreters\/filfre\/filfre\.zip">/)
        .expect(/Contents of <a href="https:\/\/ifarchive\.org\/if-archive\/infocom\/interpreters\/filfre\/filfre\.zip">infocom\/interpreters\/filfre\/filfre\.zip<\/a>/)
    })
})

describe('Search and open', () => {
    test('Index has open button for HTML file (filfre.zip)', async () => {
        await server.get('/?url=/if-archive/infocom/interpreters/filfre/filfre.zip')
        .expect(200)
        .expect('Content-Type', /html/)
        .expect(/<button class="Button StartButton" type="submit">Open Filfre.html<\/button>/)
    })

    test('Search .zip (filfre.zip)', async () => {
        await server.get('/?url=/if-archive/infocom/interpreters/filfre/filfre.zip&search=unicode')
        .expect(200)
        .expect('Cache-Control', 'max-age=1')
        .expect(/Files matching unicode in/)
        .expect(/unicode1\.dat/)
        .expect(/See all files/)
    })

    test('Search .zip JSON (filfre.zip)', async () => {
        await server.get('/?url=/if-archive/infocom/interpreters/filfre/filfre.zip&search=unicode&json')
        .expect(200)
        .expect('Content-Type', /json/)
        .expect({
            "files": ["unicode1.dat", "unicode2.dat", "unicode3.dat", "unicode4.dat"],
            "hash": "0ia9p4q5q4",
        })
    })

    test('Open exact file name (filfre.zip/helpers.ini)', async () => {
        await server.get('/?url=/if-archive/infocom/interpreters/filfre/filfre.zip&open=helpers.ini')
        .expect([301, 308])
        .expect('Cache-Control', 'max-age=1')
        .expect('Location', '/0ia9p4q5q4/helpers.ini')
    })

    test('Open case insensitive file name (filfre.zip/helpers.ini)', async () => {
        await server.get('/?url=/if-archive/infocom/interpreters/filfre/filfre.zip&open=HELPERS.ini')
        .expect([301, 308])
        .expect('Location', '/0ia9p4q5q4/helpers.ini')
    })

    test('Open file of same type (filfre.zip/Filfre.html)', async () => {
        await server.get('/?url=/if-archive/infocom/interpreters/filfre/filfre.zip&open=index.html')
        .expect([301, 307])
        .expect('Location', '/0ia9p4q5q4/Filfre.html')
    })

    test('Open unicode file name (metamorpR.zip/Варианты%20Прохождения.txt)', async () => {
        await server.get('/?url=/if-archive/games/zcode/russian/metamorpR.zip&open=Варианты%20Прохождения.txt')
        .expect([301, 308])
        .expect('Location', encodeURI('/1uocvi9esl/Варианты Прохождения.txt'))
    })
})

describe('Archive formats', () => {
    // .zip index test is above

    test('.zip text file (filfre.zip/helpers.ini)', async () => {
        await server.get('/0ia9p4q5q4/helpers.ini')
        .expect(200)
        .expect('Access-Control-Allow-Origin', '*')
        .expect('Cache-Control', 'max-age=1')
        .expect('Content-Encoding', /gzip/)
        .expect('Content-Type', /text\/plain; charset=(us-ascii|UTF-8|windows-1252)$/)
        .expect('ETag', /"\w+:\w+"/)
        .expect(/about/)
    })

    test('.zip Implode method (adv350de.zip/TEXT.TXT)', async () => {
        await server.get('/2henxb723r/TEXT.TXT')
        .expect(200)
        .expect('Content-Type', /text\/plain; charset=(us-ascii|UTF-8|windows-1252)$/)
        .expect(/1,YOU ARE STANDING AT THE END OF A ROAD BEFORE A SMALL BRICK BUILDING\./)
    })

    test('.zip Shrink method (adv350de.zip/YES.FOR)', async () => {
        await server.get('/2henxb723r/YES.FOR')
        .expect(200)
        .expect('Content-Type', /text\/x-fortran; charset=(us-ascii|UTF-8|windows-1252)$/)
        .expect(/C  CALL YESX \(BELOW\) WITH MESSAGES FROM SECTION 6\./)
    })

    test('.tar.gz (fizmo-0.6.1.tar.gz)', async () => {
        await server.get('/?url=/if-archive/infocom/interpreters/fizmo/fizmo-0.6.1.tar.gz')
        .expect(200)
        .expect('Content-Type', /html/)
        .expect(/fizmo-0\.6\.1\/src\/fizmo\/fizmo.c/)
    })

    test('.tgz (inform.xml.tgz)', async () => {
        await server.get('/?url=/if-archive/programming/editors/inform.xml.tgz')
        .expect(200)
        .expect('Content-Type', /html/)
        .expect(/inform\.xml/)
    })

    test('Normalised .tar.gz file paths (mansion-19.2.tar.gz)', async () => {
        await server.get('/?url=/if-archive/games/pc/mansion-19.2.tar.gz&json')
        .expect(200)
        .expect({
            files: ["mansion-19.2", "mansion-19.2/COPYRIGHT", "mansion-19.2/Makefile", "mansion-19.2/README",
                "mansion-19.2/THANKS", "mansion-19.2/mansion.6", "mansion-19.2/mansion.c", "mansion-19.2/mansion.exe",
                "mansion-19.2/mansion.f", "mansion-19.2/mansion.h"],
            hash: "020qx0inro",
        })
    })

    test('.tar.gz text file (fizmo-0.6.1.tar.gz/fizmo-0.6.1/README.txt)', async () => {
        await server.get('/07cf36hsc8/fizmo-0.6.1/README.txt')
        .expect(200)
        .expect('Content-Encoding', /gzip/)
        .expect('Content-Type', /text\/plain; charset=(us-ascii|UTF-8|windows-1252)$/)
        .expect(/Fizmo is a Z-Machine interpreter \("Fizmo Interprets Z-Machine Opcodes"\)/)
    })

    test('.tar.Z (sciibin-3.1.tar.Z)', async () => {
        await server.get('/?url=/if-archive/download-tools/unix/sciibin-3.1.tar.Z')
        .expect(200)
        .expect('Content-Type', /html/)
        .expect(/sciibin\.c/)
    })

    test('.tar.Z text file (sciibin-3.1.tar.Z/README)', async () => {
        await server.get('/0ec66tdek2/README')
        .expect(200)
        .expect('Content-Encoding', /gzip/)
        .expect('Content-Type', /text\/plain; charset=(us-ascii|UTF-8|windows-1252)$/)
        .expect(/sciibin  - view and extract from binscii files/)
    })
})

describe('File types and unicode', () => {
    test('.zip binary file (filfre.zip/filfre.exe)', async () => {
        await server.get('/0ia9p4q5q4/filfre.exe')
        .expect(200)
        .expect('Content-Encoding', /gzip/)
        .expect('Content-Type', 'application/octet-stream')
    })

    test('.zip PDF file (Nightfall.zip/Nightfall Map.pdf)', async () => {
        await server.get('/2jxm5epanu/Nightfall%20Map.pdf')
        .expect(200)
        .expect('Content-Encoding', /gzip/)
        .expect('Content-Type', 'application/pdf')
    })

    test('.zip IF storyfile (Nightfall.zip/Nightfall.gblorb)', async () => {
        await server.get('/2jxm5epanu/Nightfall.gblorb')
        .expect(200)
        .expect('Access-Control-Allow-Origin', '*')
        .expect('Cache-Control', 'max-age=1')
        .expect('Content-Encoding', /gzip/)
        .expect('Content-Type', 'application/x-blorb;profile="glulx"')
    })

    test('.zip audio (EscapeFromClusterZeta.zip/gorgocomehome.mp3)', async () => {
        await server.get('/2rffvaiqp8/gorgocomehome.mp3')
        .expect(200)
        .expect('Content-Encoding', /gzip/)
        .expect('Content-Type', 'audio/mpeg')
    })

    test('.zip image (EscapeFromClusterZeta.zip/images/captain.png)', async () => {
        await server.get('/2rffvaiqp8/images/captain.png')
        .expect(200)
        .expect('Content-Encoding', /gzip/)
        .expect('Content-Type', 'image/png')
    })

    test('Unknown file type', async () => {
        await server.get('/19ozsz9ik1/CASTLE2.D$$')
        .expect(200)
        .expect('Content-Type', 'application/octet-stream')
    })

    test('Unicode index', async () => {
        await server.get('/?url=/if-archive/games/zcode/russian/metamorpR.zip')
        .expect(200)
        .expect('Content-Type', 'text/html; charset=utf-8')
        .expect(/Варианты Прохождения\.txt/)
    })

    test('UTF-8 file content', async () => {
        await subdomain_server.get('/2ko14bjbpt/Biblioteca.html')
        .expect(200)
        .expect('Content-Type', 'text/html; charset=UTF-8')
        .expect(/El astronauta regresó y reprogramó la computadora/)
    })

    test('Non-UTF-8 file content', async () => {
        await server.get('/1uocvi9esl/Варианты%20Прохождения.txt')
        .expect(200)
        .expect('Content-Type', 'text/plain; charset=windows-1251')
        // Supertest doesn't decode based on the charset so we'd have to manually do it. TODO
        //.expect(/Как достать свиток из трубки/)
    })
})

describe('ETag/If-None-Match', () => {
    test('Index page', async () => {
        const etag = (await server.get('/?url=/if-archive/infocom/interpreters/filfre/filfre.zip'))
            .headers['etag']

        await server.get('/?url=/if-archive/infocom/interpreters/filfre/filfre.zip')
        .set('If-None-Match', etag)
        .expect(304)

        await server.get('/?url=/if-archive/infocom/interpreters/filfre/filfre.zip')
        .set('If-None-Match', '"0:0"')
        .expect('Cache-Control', 'max-age=1')
        .expect(200)
    })

    test('File extraction', async () => {
        const etag = (await server.get('/0ia9p4q5q4/helpers.ini'))
            .headers['etag']

        await server.get('/0ia9p4q5q4/helpers.ini')
        .set('If-None-Match', etag)
        .expect(304)

        await server.get('/0ia9p4q5q4/helpers.ini')
        .set('If-None-Match', '"0:0"')
        .expect('Cache-Control', 'max-age=1')
        .expect(200)
    })
})

describe('Conditional requests directly to the app', () => {
    const index = '/?url=/if-archive/infocom/interpreters/filfre/filfre.zip'
    const file = '/0ia9p4q5q4/helpers.ini'

    test.each([
        [index, 'max-age=1'],
        [file, 'max-age=1'],
        [file + '?lastmod=1359025672', 'max-age=31536000'],
    ])('Preserves the ETag and cache lifetime on 304 for %s', async (path, cacheControl) => {
        const {headers} = await appGet(path).expect(200).expect('Cache-Control', cacheControl)
        await appGet(path)
        .set('If-None-Match', headers.etag)
        .set('Cache-Control', 'no-cache')
        .expect(304)
        .expect('ETag', headers.etag)
        .expect('Cache-Control', cacheControl)
        .expect('')

        await appGet(path).set('If-None-Match', '"0:0"').expect(200).expect('ETag', headers.etag)
    })

    test('Opening a file takes precedence over a matching index ETag', async () => {
        const {headers} = await appGet(index).expect(200)
        await appGet(index + '&open=helpers.ini')
        .set('If-None-Match', headers.etag)
        .expect(308)
        .expect('Location', file)
    })

    test('Domain and folder redirects take precedence over a matching file ETag', async () => {
        const {headers} = await appGet(file).expect(200)
        await appGet(file, '0ia9p4q5q4.localhost')
        .set('If-None-Match', headers.etag)
        .expect(307)
        .expect('Location', '//localhost' + file + '?lastmod=1359025672')
        .expect('Cache-Control', 'max-age=1')

        await appGet('/0ia9p4q5q4/folder/')
        .set('If-None-Match', headers.etag)
        .expect(308)
        .expect('Location', index)
    })

    test('Failed archive downloads have zero cache lifetime', async () => {
        await mock_ifarchive_server.get('/configure?op=internal_server_error&val=1').expect(200)
        try {
            await appGet('/?url=/if-archive/games/twine/russian/Nigahiga.zip')
            .expect(502)
            .expect('Cache-Control', 'max-age=0')
        } finally {
            await mock_ifarchive_server.get('/configure?op=internal_server_error&val=0').expect(200)
        }
    })
})

describe('Nginx caching', () => {
    test('Revalidates expired indexes and subdomain files when clients request no-cache', async () => {
        const filfre_index = '/?url=/if-archive/infocom/interpreters/filfre/filfre.zip&cache-test'
        const sherlock_html = '/23trpo9d1a/SHERLOCK.HTM?cache-test'
        const {headers: filfre_index_headers} = await server.get(filfre_index).expect(200)
        await server.get(sherlock_html).expect(308)
        await subdomain_server.get(sherlock_html).expect(200)

        // Evict Filfre and Sherlock from the app while nginx still has their responses.
        await fill_cache()
        const cached = fs.readdirSync('data/cache/')
        assert(!test_cached_files(['0ia9p4q5q4', '23trpo9d1a']), 'Filfre and Sherlock were not evicted from the app cache')

        // Nginx measures freshness in whole seconds.
        await proxy_delay()

        await server.get(filfre_index)
        .set('If-None-Match', filfre_index_headers.etag)
        .set('Pragma', 'no-cache')
        .set('Cache-Control', 'no-cache')
        .expect(304)
        .expect('X-Cache', 'REVALIDATED')
        .expect('ETag', filfre_index_headers.etag)

        await subdomain_server.get(sherlock_html)
        .set('Cache-Control', 'no-cache')
        .expect(200)
        .expect('X-Cache', 'REVALIDATED')
        .expect(/Sherlock by Melbourne House/)

        await server.get(sherlock_html).expect(308).expect('X-Cache', 'HIT')
        assert.sameMembers(fs.readdirSync('data/cache/'), cached, 'Revalidation downloaded an archive')
    }, 15000)

    test('Always fetches live status from the app', async () => {
        await server.get('/status').expect(200).expect('X-Cache', 'MISS')
        await server.get('/status').expect(200).expect('X-Cache', 'MISS')
    })

    test('Serves versioned files from cache and keeps unversioned URLs separate', async () => {
        const path = '/23trpo9d1a/SHERL101.JPG'
        const versioned = path + '?lastmod=887000400'
        const {headers} = await server.get(versioned).expect(200)
        await server.get(versioned).set('If-None-Match', headers.etag)
        .expect(304)
        .expect('X-Cache', 'HIT')
        await server.get(path).expect(200).expect('Cache-Control', 'max-age=1')
    })
})

describe('Subdomains and redirects', () => {
    test('Redirects file with wrong case', async () => {
        await server.get('/23trpo9d1a/sherl101.jpg')
        .expect([301, 307])
        .expect('Location', '/23trpo9d1a/SHERL101.JPG')
    })

    test('Redirects unicode file with wrong case', async () => {
        await server.get('/1uocvi9esl/ВАРИАНТЫ ПРОХОЖДЕНИЯ.TXT')
        .expect([301, 307, 308])
        .expect('Location', encodeURI('/1uocvi9esl/Варианты Прохождения.txt'))
    })

    test('Redirect HTML to subdomain', async () => {
        await server.get('/23trpo9d1a/SHERLOCK.HTM')
        .expect([301, 308])
        .expect('Cache-Control', 'max-age=31536000')
        .expect('Location', '//23trpo9d1a.localhost/23trpo9d1a/SHERLOCK.HTM')
    })

    test('Redirect HTML with unicode filename to subdomain', async () => {
        await server.get('/0dkzzaa7mk/Нигахига.html')
        .expect([301, 308])
        .expect('Cache-Control', 'max-age=31536000')
        .expect('Location', encodeURI('//0dkzzaa7mk.localhost/0dkzzaa7mk/Нигахига.html'))
    })

    test('HTML file on subdomain (Sherlock.zip/SHERLOCK.HTM)', async () => {
        await subdomain_server.get('/23trpo9d1a/SHERLOCK.HTM')
        .expect(200)
        .expect('Cache-Control', 'max-age=1')
        .expect('Content-Encoding', /gzip/)
        .expect('Content-Type', /text\/html/)
        .expect(/Sherlock by Melbourne House/)
    })

    test('Redirect safe file on subdomain to main domain', async () => {
        await subdomain_server.get('/23trpo9d1a/SHERL101.JPG')
        .expect([302, 307])
        .expect('Location', '//localhost/23trpo9d1a/SHERL101.JPG?lastmod=887000400')
    })

    test('Redirect safe unicode file on subdomain to main domain', async () => {
        await subdomain_server.get('/1uocvi9esl/Варианты Прохождения.txt')
        .expect([302, 307])
        .expect('Location', encodeURI('//localhost/1uocvi9esl/Варианты Прохождения.txt?lastmod=1214315869'))
    })

    test('Safe file on main domain with ?lastmod', async () => {
        await server.get('/23trpo9d1a/SHERL101.JPG?lastmod=887000400')
        .expect(200)
        .expect('Cache-Control', 'max-age=31536000')
    })
})

describe('Status and updating the archive index', () => {
    test('Status', async () => {
        await server.get('/status')
        .expect(200)
        .expect('Cache-Control', 'private, no-cache, no-store')
        .expect('Content-Type', /json/)
        .expect(/{"cache_entries":\d+,"index_files":\d+,"status":"ok"}/)
    })

    test('Check the index (unchanged)', async () => {
        await server.post('/?recheck_index')
        .type('form')
        .send({key: 'key'})
        .expect(200)
        .expect('Index unchanged')
    })

    test('Check the index (changed)', async () => {
        await update_master_index_etag()

        await server.post('/?recheck_index')
        .type('form')
        .send({key: 'key'})
        .expect(200)
        .expect('Index updated')
    })

    test('Cached files are deleted after the index is updated', async () => {
        // Use fresh nginx cache keys so both downloads reach the app.
        const filfre_index = '/?url=/if-archive/infocom/interpreters/filfre/filfre.zip&update-test'
        const fizmo_index = '/?url=/if-archive/infocom/interpreters/fizmo/fizmo-0.6.1.tar.gz&update-test'
        const {headers: filfre_index_headers} = await server.get(filfre_index).expect(200)
        const filfre_file = '/0ia9p4q5q4/helpers.ini'
        const filfre_file_original = await appGet(filfre_file).expect(200)
        await server.get(fizmo_index).expect(200)
        assert(test_cached_files(['0ia9p4q5q4', '07cf36hsc8']) === 2, 'Filfre and Fizmo were not downloaded')

        // Update the index
        await mock_ifarchive_server.get('/configure?op=filfre_rawdate&val=1000').expect(200)
        await mock_ifarchive_server.get('/configure?op=fizmo_exists&val=0').expect(200)
        await update_master_index()

        // Check the file cache again
        assert(!test_cached_files(['0ia9p4q5q4', '07cf36hsc8']), 'Filfre and Fizmo were not deleted')

        const filfre_file_refreshed = await appGet(filfre_file).set('If-None-Match', filfre_file_original.headers.etag)
        .expect(200)
        .expect(/about/)
        assert(filfre_file_refreshed.headers.etag && filfre_file_refreshed.headers.etag !== filfre_file_original.headers.etag, 'Filfre file ETag is not new')

        // Once stale, nginx must replace the changed index and stop serving the removed one.
        await proxy_delay()

        const filfre_index_updated = await server.get(filfre_index).set('If-None-Match', filfre_index_headers.etag)
        .expect(200)
        .expect('X-Cache', 'EXPIRED')
        assert(filfre_index_updated.headers.etag && filfre_index_updated.headers.etag !== filfre_index_headers.etag, 'Filfre index ETag is not new')
        await server.get(fizmo_index).expect(404)

        // Restore Fizmo in the master index
        await mock_ifarchive_server.get('/configure?op=fizmo_exists&val=1').expect(200)
        await update_master_index()
    }, 15000)

    test(`Checking the index doesn't lock all of ArchiveIndex`, async () => {
        // Ensure Filfre is in the cache
        await server.get('/?url=/if-archive/infocom/interpreters/filfre/filfre.zip').expect(200)

        // Switch the mock server to sleep before returning requests
        await update_master_index_etag()
        // We have to make two requests to download Master-Index.xml, so set the sleep time to 50ms
        await mock_ifarchive_server.get('/configure?op=sleep&val=50').expect(200)

        // Request both the index recheck and Filfre at the same time
        const before = Date.now()
        let after_filfre = 0
        await Promise.all([
            update_master_index(false),
            (async () => {
                await appGet('/?url=/if-archive/infocom/interpreters/filfre/filfre.zip').expect(200)
                after_filfre = Date.now()
            })(),
        ])
        const after_both = Date.now()

        assert(after_filfre - before < 100, 'ArchiveIndex updating delays affected requests for files in the cache')
        assert(after_both - before > 99, 'The parallel requests did not take more than 100ms')

        // Revert the mock server
        await mock_ifarchive_server.get('/configure?op=sleep&val=0').expect(200)
    })
})

describe('Cache eviction', () => {
    test('Cache evicts files as needed', async () => {
        // Fill the cache up
        await server.get('/?url=/if-archive/games/twine/EscapeFromClusterZeta.zip').expect(200)
        await server.get('/?url=/if-archive/games/twine/esthers.zip').expect(200)

        // Check the cache only has these two files
        await server.get('/status')
        .expect(200)
        .expect(res => res.body.cache_entries === 2)
        assert(fs.readdirSync('data/cache/').length === 2, 'Cache folder had more files than expected')

        // Request another large file
        await server.get('/?url=/if-archive/games/twine/empyreum.zip').expect(200)

        // Check the cache is down to one file
        await server.get('/status')
        .expect(200)
        .expect(res => res.body.cache_entries === 1)
        assert(fs.readdirSync('data/cache/').length === 1, 'Cache folder had more files than expected')
    })
})

describe('Errors', () => {
    test('Non existent archive', async () => {
        await server.get('/?url=/if-archive/fake/file.zip')
        .expect(404)
        .expect('Cache-Control', 'max-age=1')
        .expect(/Unknown file/)
    })

    test('Non ifarchive.org file', async () => {
        await server.get('/?url=https://iplayif.com/fake/file.zip')
        .expect(400)
        .expect('Cache-Control', 'max-age=31536000')
    })

    test('ifarchive.org file outside /if-archive/ folder', async () => {
        await server.get('/?url=/infocom/interpreters/filfre/filfre.zip')
        .expect(403)
        .expect('Cache-Control', 'max-age=31536000')
    })

    test('Extract non existent file (filfre.zip/README)', async () => {
        await server.get('/0ia9p4q5q4/README')
        .expect('Cache-Control', 'max-age=1')
        .expect(404)
    })

    test('Open non-existent file (filfre.zip/README)', async () => {
        await server.get('/?url=/if-archive/infocom/interpreters/filfre/filfre.zip&open=README')
        .expect(404)
    })

    test('Too many subdomains', async () => {
        await request('http://double.subdomains.localhost:80').get('/23trpo9d1a/SHERLOCK.HTM')
        .expect(400)
        .expect('Cache-Control', 'max-age=31536000')
    })

    test('Recheck the index with incorrect key', async () => {
        await server.post('/?recheck_index')
        .type('form')
        .send({key: 'badkey'})
        .expect(401)
        .expect('Secret key does not match')

        await server.post('/?recheck_index')
        .type('form')
        .expect(400)
        .expect('Invalid request')
    })
})

describe('Edge cases', () => {
    test(`If while a file's archive index entry is updated while it's being downloaded, don't cache it`, async () => {
        // Start by ensuring Filfre/Fizmo aren't in the cache to begin with
        await fill_cache()
        assert(!test_cached_files(['0ia9p4q5q4', '07cf36hsc8']), 'Filfre or Fizmo were cached')

        // Make the mock server slow
        await mock_ifarchive_server.get('/configure?op=sleep&val=100').expect(200)
        // Request Fiflre and Fizmo but do not await them
        const filfre_request = start_slow_request('/?url=/if-archive/infocom/interpreters/filfre/filfre.zip')
        const fizmo_request = start_slow_request('/?url=/if-archive/infocom/interpreters/fizmo/fizmo-0.6.1.tar.gz')
        // Make the mock server fast again
        await mock_ifarchive_server.get('/configure?op=sleep&val=0').expect(200)

        // Update the Master-Index
        await mock_ifarchive_server.get('/configure?op=filfre_rawdate&val=2000').expect(200)
        await mock_ifarchive_server.get('/configure?op=fizmo_exists&val=0').expect(200)
        await update_master_index()

        // Now we can await the requests
        await Promise.all([filfre_request, fizmo_request])

        // Check that Filfre and Fizmo are no longer cached
        assert(!test_cached_files(['0ia9p4q5q4', '07cf36hsc8']), 'Filfre or Fizmo were cached')

        // Revert Fizmo in the master index
        await mock_ifarchive_server.get('/configure?op=fizmo_exists&val=1').expect(200)
        await update_master_index()
    })

    test(`Download errors do not result in the file being forever undownloadable`, async () => {
        // Start by ensuring Filfre/Fizmo aren't in the cache to begin with
        await fill_cache()
        assert(!test_cached_files(['07cf36hsc8']), 'Filfre was cached')

        // Stop Fizmo being downloaded (without being removed from the inedx) and try to download it
        await mock_ifarchive_server.get('/configure?op=fizmo_exists&val=0').expect(200)
        await appGet('/?url=/if-archive/infocom/interpreters/fizmo/fizmo-0.6.1.tar.gz').expect(502)

        // Now reenable Fizmo
        await mock_ifarchive_server.get('/configure?op=fizmo_exists&val=1').expect(200)
        await appGet('/?url=/if-archive/infocom/interpreters/fizmo/fizmo-0.6.1.tar.gz').expect(200)
    })
})