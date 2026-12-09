import {execSync} from 'node:child_process'
import {afterAll, beforeAll} from 'vitest'

export function setup(optionsfile = 'options') {
    beforeAll(() => {
        docker_up(optionsfile)
    })
    afterAll(() => {
        docker_down()
    })
}

function docker_up(optionsfile: string) {
    execSync(`cp ${optionsfile}.json ../data/options.json`)
    execSync('docker compose -f ../docker-compose.yml up --build -d --quiet-build --wait')
}

function docker_down() {
    execSync('docker compose -f ../docker-compose.yml down -t 1')
}