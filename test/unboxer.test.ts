import request from 'supertest'
import {describe, test} from 'vitest'

import {setup} from './setup.ts'

setup()

const server_path = 'http://localhost:80'
const server = request(server_path)

const filfre_html_last_modified = new Date('2013-01-24Z11:07:52').toUTCString()
const filfre_html_last_modified_stale = new Date('2013-01-20Z').toUTCString()

describe('Homepage and indexes', () => {
    test('/', async () => {
        await server.get('/')
        .expect(200)
        .expect('Access-Control-Allow-Origin', '*')
        .expect('Content-Encoding', /gzip/)
        .expect('Content-Type', /html/)
        .expect(/IF Archive Unboxing Service/)
    })

    test('filfre.zip', async () => {
        await server.get('/?url=/if-archive/infocom/interpreters/filfre/filfre.zip')
        .expect(200)
        .expect('Content-Type', /html/)
        .expect('Last-Modified', filfre_html_last_modified)
        .expect(/filfre\.exe/)
    })

    test('filfre.zip JSON', async () => {
        await server.get('/?url=/if-archive/infocom/interpreters/filfre/filfre.zip&json')
        .expect(200)
        .expect('Content-Type', /json/)
        .expect(/"filfre\.exe"/)
    })

    test('non existent', async () => {
        await server.get('/?url=/if-archive/fake/file.zip')
        .expect(404)
        .expect(/Unknown file/)
    })
})

describe('Zip resources', () => {
    test('filfre.zip/Filfre.html', async () => {
        await server.get('/0ia9p4q5q4/Filfre.html')
        .expect(200)
        .expect('Access-Control-Allow-Origin', '*')
        .expect('Content-Encoding', /gzip/)
        .expect('Content-Type', /^text\/html; charset=(us-ascii|windows-1252)$/)
        .expect('Last-Modified', filfre_html_last_modified)
        .expect(/Filfre: A Windows Interactive Fiction Interpreter/)
    })

    test('filfre.zip/filfre.exe', async () => {
        await server.get('/0ia9p4q5q4/filfre.exe')
        .expect(200)
        .expect('Content-Encoding', /gzip/)
        .expect('Content-Type', /application\//)
    })

    test('filfre.zip/helpers.ini', async () => {
        await server.get('/0ia9p4q5q4/helpers.ini')
        .expect(200)
        .expect('Content-Encoding', /gzip/)
        .expect('Content-Type', /text\/plain; charset=(us-ascii|windows-1252)$/)
        .expect(/about/)
    })

    test('filfre_src.zip/filfre.cpp', async () => {
        await server.get('/2ln44964sl/filfre.cpp')
        .expect(200)
        .expect('Content-Encoding', /gzip/)
        .expect('Content-Type', /^text\/(plain|x-c); charset=(utf-8|windows-1252)$/)
        .expect(/WINAPI WinMain\(HINSTANCE, HINSTANCE, LPSTR, int\)/)
    })

    test('Nightfall.zip/Nightfall Map.pdf', async () => {
        await server.get('/2jxm5epanu/Nightfall%20Map.pdf')
        .expect(200)
        .expect('Content-Encoding', /gzip/)
        .expect('Content-Type', 'application/pdf')
    })

    test('Nightfall.zip/Nightfall.gblorb', async () => {
        await server.get('/2jxm5epanu/Nightfall.gblorb')
        .expect(200)
        .expect('Access-Control-Allow-Origin', '*')
        .expect('Content-Encoding', /gzip/)
        .expect('Content-Type', 'application/x-blorb;profile="glulx"')
    })
})

describe('Last-Modified/If-Modified-Since', () => {
    test('filfre.zip current', async () => {
        await server.get('/?url=/if-archive/infocom/interpreters/filfre/filfre.zip')
        .set('If-Modified-Since', filfre_html_last_modified)
        .expect(304)
    })

    test('filfre.zip stale', async () => {
        await server.get('/?url=/if-archive/infocom/interpreters/filfre/filfre.zip')
        .set('If-Modified-Since', filfre_html_last_modified_stale)
        .expect(200)
    })

    test('filfre.zip/Filfre.html current', async () => {
        await server.get('/0ia9p4q5q4/Filfre.html')
        .set('If-Modified-Since', filfre_html_last_modified)
        .expect(304)
    })

    test('filfre.zip/Filfre.html stale', async () => {
        await server.get('/0ia9p4q5q4/Filfre.html')
        .set('If-Modified-Since', filfre_html_last_modified_stale)
        .expect(200)
    })
})

describe('Unicode', () => {
    test('Unicode index', async () => {
        await server.get('/?url=/if-archive/games/zcode/russian/metamorpR.zip')
        .expect(200)
        .expect('Content-Type', 'text/html; charset=utf-8')
        .expect(/Варианты Прохождения\.txt/)
    })

    test('Unicode file content', async () => {
        await server.get('/1uocvi9esl/Варианты%20Прохождения.txt')
        .expect(200)
        .expect('Content-Type', 'text/plain; charset=windows-1251')
        // Supertest doesn't decode based on the charset so we'd have to manually do it. TODO
        //.expect(/Как достать свиток из трубки/)
    })
})

describe('Redirects', () => {
    test('Redirects file with wrong case', async () => {
        await server.get('/23trpo9d1a/sherl101.jpg')
        .expect([301, 307])
        .expect('Location', '/23trpo9d1a/SHERL101.JPG')
    })
})