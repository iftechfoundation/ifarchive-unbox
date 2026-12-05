import request from 'supertest'
import {describe, test} from 'vitest'

const server_path = 'http://localhost:80'
const server = request(server_path)

describe('Homepage', () => {
    test('/', async () => {
        await server.get('/')
        .expect(200)
        .expect('Content-Encoding', /gzip/)
        .expect('Content-Type', /html/)
        .expect(/IF Archive Unboxing Service/)
    })

    test('filfre.zip', async () => {
        await server.get('/?url=/if-archive/infocom/interpreters/filfre/filfre.zip')
        .expect(200)
        .expect('Content-Type', /html/)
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