import request from 'supertest'
import {describe, test} from 'vitest'

import {setup} from './setup.ts'

setup('options-subdomains')

const root_server = request('http://localhost:80')
const sherlock_server = request('http://23trpo9d1a.localhost:80')

describe('Subdomain', () => {
    test('Sherlock.zip/SHERLOCK.HTM', async () => {
        await sherlock_server.get('/23trpo9d1a/SHERLOCK.HTM')
        .expect(200)
        .expect('Content-Encoding', /gzip/)
        .expect('Content-Type', /text\/html/)
        .expect(/Sherlock by Melbourne House/)
    })
})

describe('Redirects', () => {
    test('Redirect HTML to subdomain', async () => {
        await root_server.get('/23trpo9d1a/SHERLOCK.HTM')
        .expect([301, 308])
        .expect('Location', '//23trpo9d1a.localhost/23trpo9d1a/SHERLOCK.HTM')
    })

    test('Redirect safe file on subdomain to main domain', async () => {
        await sherlock_server.get('/23trpo9d1a/SHERL101.JPG')
        .expect([302, 307])
        .expect('Location', /\/\/localhost\/23trpo9d1a\/SHERL101.JPG/)
    })
})