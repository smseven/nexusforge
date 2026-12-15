package com.example.warmup;

import org.springframework.boot.SpringApplication;
import org.springframework.boot.autoconfigure.SpringBootApplication;
import org.springframework.web.bind.annotation.GetMapping;
import org.springframework.web.bind.annotation.RestController;

/** 이미지를 만들 때 받아 둔 의존성이 실제로 빌드되는지 확인하는 작은 앱. 이미지에는 남지 않는다. */
@SpringBootApplication
@RestController
public class WarmupApplication {

    public static void main(String[] args) {
        SpringApplication.run(WarmupApplication.class, args);
    }

    @GetMapping("/health")
    public String health() {
        return "ok";
    }
}
