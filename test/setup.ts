import fs from 'fs'
import {execSync} from 'child_process'
import {afterAll, beforeAll} from 'vitest'

export function setup(options: any) {
    beforeAll(() => {
        docker_up(options)
    })
    afterAll(() => {
        docker_down()
    })
}

function docker_up(options: any) {
    fs.writeFileSync('data/options.json', JSON.stringify(options))
    execSync('docker compose -f ../docker-compose.yml -f compose.test.yaml --profile test up -d --wait', { stdio: 'inherit' })
}

function docker_down() {
    execSync('docker compose -f ../docker-compose.yml --profile test  down -t 1')
}