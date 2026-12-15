package com.example.warmup;

import static org.assertj.core.api.Assertions.assertThat;

import org.junit.jupiter.api.Test;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.boot.test.context.SpringBootTest;

@SpringBootTest
class WarmupApplicationTests {

    @Autowired
    WarmupApplication app;

    @Test
    void healthAnswersOk() {
        assertThat(app.health()).isEqualTo("ok");
    }
}
