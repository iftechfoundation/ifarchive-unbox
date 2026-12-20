import fs from 'fs'
import request from 'supertest'
import {assert, describe, test} from 'vitest'

import {setup} from './setup.ts'

setup({
    domain: 'localhost',
    index: {
        recheck_key: 'key',
    },
    subdomains: true,
})

const server = request('http://localhost:80')

describe('Test against the actual live IF Archive server', () => {
    test('Index page (filfre.zip)', async () => {
        await server.get('/?url=/if-archive/infocom/interpreters/filfre/filfre.zip')
        .expect(200)
        .expect('Cache-Control', 'max-age=300')
        .expect('Content-Type', /html/)
        .expect('ETag', /"\w+:\w+"/)
        .expect(/filfre\.exe/)
    })

    test('.zip text file (filfre.zip/helpers.ini)', async () => {
        await server.get('/0ia9p4q5q4/helpers.ini')
        .expect(200)
        .expect('Access-Control-Allow-Origin', '*')
        .expect('Cache-Control', 'max-age=300')
        .expect('Content-Encoding', /gzip/)
        .expect('Content-Type', /text\/plain; charset=(us-ascii|UTF-8|windows-1252)$/)
        .expect('ETag', /"\w+:\w+"/)
        .expect(/about/)
    })

    test('.zip binary file (filfre.zip/filfre.exe)', async () => {
        await server.get('/0ia9p4q5q4/filfre.exe')
        .expect(200)
        .expect('Content-Encoding', /gzip/)
        .expect('Content-Type', 'application/octet-stream')
    })
})

describe('Status and recheck_index', () => {
    test('Status', async () => {
        await server.get('/status')
        .expect(200)
        .expect('Cache-Control', 'private, no-cache, no-store')
        .expect('Content-Type', /json/)
        .expect(/{"cache_entries":\d+,"index_files":\d+,"status":"ok"}/)
    })

    test('Recheck the index', async () => {
        await server.post('/?recheck_index')
        .type('form')
        .send({key: 'key'})
        .expect(200)
        .expect('Index unchanged')
    })
})